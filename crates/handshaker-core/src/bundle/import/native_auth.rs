//! A native backup stores auth scopes by environment name, even for environments
//! with persistent Postman IDs. Rebind the imported scopes before the local merge.

use std::collections::{HashMap, HashSet};

use super::{distinguish_environments, Bundle};
use crate::auth::{RequestAuth, SavedAuthConfig};
use crate::collections::{Item, RequestTemplate};
use crate::env::Environment;
use crate::CoreError;

pub(super) fn restore_environments(
    bundle: &mut Bundle,
    existing: &[Environment],
) -> Result<(), CoreError> {
    // Collection-only exports carry no environment identities to remap.
    if bundle.environments.is_empty() {
        return Ok(());
    }
    let original: Vec<_> = bundle.environments.iter().map(|e| e.name.clone()).collect();
    distinguish_environments(&mut bundle.environments, existing)?;
    let mut names = EnvironmentNames::default();
    names
        .destinations
        .extend(existing.iter().map(|e| e.name.as_str()));
    for (before, env) in original.into_iter().zip(&bundle.environments) {
        // Two source IDs can be distinguished by the importer, but a scope
        // containing their shared original name cannot identify either one.
        if names.by_original.insert(before, &env.name).is_some() {
            return Err(CoreError::EnvironmentImportConflict);
        }
        names.destinations.insert(env.name.as_str());
    }
    for collection in &mut bundle.collections {
        names.rebind(&mut collection.auth)?;
        names.rebind_items(&mut collection.items)?;
    }
    Ok(())
}

#[derive(Default)]
struct EnvironmentNames<'a> {
    by_original: HashMap<String, &'a String>,
    destinations: HashSet<&'a str>,
}

impl EnvironmentNames<'_> {
    fn rebind(&self, auth: &mut SavedAuthConfig) -> Result<(), CoreError> {
        let scopes = match auth {
            SavedAuthConfig::None | SavedAuthConfig::Off => return Ok(()),
            SavedAuthConfig::Basic(config) => &mut config.environments,
            SavedAuthConfig::EnvVar(config) => &mut config.environments,
            SavedAuthConfig::OAuth2ClientCredentials(config) => &mut config.environments,
        };
        for name in scopes {
            // Look up each original once, including when two names swap places.
            if let Some(&destination) = self.by_original.get(name) {
                name.clone_from(destination);
            } else if self.destinations.contains(name.as_str()) {
                // A previously missing scope would activate on an unrelated
                // environment. Dropping it could make the credential global.
                return Err(CoreError::EnvironmentImportConflict);
            }
        }
        Ok(())
    }

    fn rebind_items(&self, items: &mut [Item]) -> Result<(), CoreError> {
        for item in items {
            match item {
                Item::Folder(folder) => self.rebind_items(&mut folder.items)?,
                Item::Request(req) => match &mut req.template {
                    RequestTemplate::Grpc(template) => self.rebind(&mut template.auth)?,
                    RequestTemplate::Http(template) => {
                        if let RequestAuth::Override(auth) = &mut template.auth {
                            self.rebind(auth)?;
                        }
                    }
                },
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthCredentials, StaticTokenSource};
    use crate::bundle::{read_import_for_profile, write_bundle};
    use crate::http::request::prepare;
    use crate::send::tests::NoBuiltins;
    use serde_json::json;
    use uuid::Uuid;

    fn env(id: u128, name: &str, host: &str) -> Environment {
        Environment {
            name: name.into(),
            variables: [("host".into(), host.into())].into_iter().collect(),
            color: None,
            postman_source: Some(Uuid::from_u128(id)),
        }
    }

    fn backup() -> Bundle {
        let collection = serde_json::from_value(json!({
            "id":Uuid::from_u128(10), "name":"Test", "variables":{}, "created_at":0,
            "default_tls":true, "skip_tls_verify":false, "pinned":false,
            "auth":{"kind":"basic", "username":"user", "password":"example", "environments":["Dev"]},
            "items":[
                {"type":"request","id":Uuid::from_u128(11),"name":"Inherited","use_count":0,
                 "protocol":"http","method":"GET","url_template":"https://{{host}}",
                 "headers":[],"query":[],"body":{"kind":"none"}},
                {"type":"folder","id":Uuid::from_u128(12),"name":"Nested","items":[
                    {"type":"request","id":Uuid::from_u128(13),"name":"HTTP","use_count":0,
                     "protocol":"http","method":"GET","url_template":"https://{{host}}",
                     "headers":[],"query":[],"body":{"kind":"none"},
                     "auth":{"kind":"env_var","env_var":"TOKEN","header_name":"authorization",
                             "prefix":"Bearer ","environments":["Dev","Unrelated"]}},
                    {"type":"request","id":Uuid::from_u128(14),"name":"RPC","use_count":0,
                     "protocol":"grpc","address_template":"{{host}}:443","service":"Svc","method":"Call",
                     "body_template":"{}","metadata":[],
                     "auth":{"kind":"oauth2_client_credentials","token_url":"https://idp.test",
                             "client_id":"test","client_secret":"{{secret}}","scopes":["Dev"],
                             "environments":["Dev"]}}
                ]}
            ]
        })).unwrap();
        Bundle::new(vec![collection], vec![env(1, "Dev", "original.test")])
    }

    #[tokio::test]
    async fn restored_auth_follows_the_original_host_when_another_environment_reuses_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("backup.json");
        let paths = [file.to_string_lossy().into_owned()];
        let original = backup();
        write_bundle(&file, &original).unwrap();
        let stale = read_import_for_profile(&paths, &original.environments).unwrap();
        let profile = [
            env(1, "Local", "original.test"),
            env(2, "Dev", "other.test"),
        ];
        let preview = read_import_for_profile(&paths, &profile).unwrap();
        assert_ne!(preview.fingerprint, stale.fingerprint);
        let applied = read_import_for_profile(&paths, &profile).unwrap();
        assert_eq!(preview.fingerprint, applied.fingerprint);
        assert_eq!(preview.bundle, applied.bundle);
        assert_eq!(applied.bundle.environments, [profile[0].clone()]);

        let collection = &applied.bundle.collections[0];
        let Item::Request(req) = &collection.items[0] else {
            panic!()
        };
        let RequestTemplate::Http(http) = &req.template else {
            panic!()
        };
        let tokens = StaticTokenSource {
            header: AuthCredentials {
                header_name: "unused".into(),
                header_value: String::new(),
            },
        };
        for (env, host, authorized) in [
            (&profile[0], "original.test", true),
            (&profile[1], "other.test", false),
        ] {
            let prepared = prepare(
                http,
                Some(collection),
                Some(env),
                &tokens,
                &NoBuiltins,
                None,
                None,
            )
            .await
            .unwrap();
            assert_eq!(prepared.request.url.as_url().host_str(), Some(host));
            assert_eq!(
                prepared
                    .request
                    .headers
                    .iter()
                    .any(|(key, _)| key == "authorization"),
                authorized
            );
        }
        let nested = &serde_json::to_value(collection).unwrap()["items"][1]["items"];
        assert_eq!(
            nested[0]["auth"]["environments"],
            json!(["Local", "Unrelated"])
        );
        assert_eq!(nested[1]["auth"]["environments"], json!(["Local"]));
        assert_eq!(nested[1]["auth"]["scopes"], json!(["Dev"]));
    }

    #[test]
    fn swapped_and_suffixed_names_are_rebound_once() {
        let mut swapped = backup();
        swapped.environments.push(env(2, "Local", "other.test"));
        let profile = [
            env(1, "Local", "original.test"),
            env(2, "Dev", "other.test"),
        ];
        restore_environments(&mut swapped, &profile).unwrap();
        let SavedAuthConfig::Basic(auth) = &swapped.collections[0].auth else {
            panic!()
        };
        assert_eq!(auth.environments, ["Local"]);

        let mut suffixed = backup();
        restore_environments(&mut suffixed, &profile[1..]).unwrap();
        let SavedAuthConfig::Basic(auth) = &suffixed.collections[0].auth else {
            panic!()
        };
        assert_eq!(auth.environments, ["Dev (2)"]);
    }

    #[test]
    fn ambiguous_scopes_cannot_activate_on_a_different_environment() {
        let mut duplicate = backup();
        duplicate.environments.push(env(2, "Dev", "other.test"));
        assert!(matches!(
            restore_environments(&mut duplicate, &[]),
            Err(CoreError::EnvironmentImportConflict)
        ));

        let mut missing = backup();
        let SavedAuthConfig::Basic(auth) = &mut missing.collections[0].auth else {
            panic!()
        };
        auth.environments = vec!["Local".into()];
        for id in [1, 2] {
            let profile = [env(id, "Local", "other.test")];
            assert!(matches!(
                restore_environments(&mut missing.clone(), &profile),
                Err(CoreError::EnvironmentImportConflict)
            ));
        }
        missing.environments.clear();
        let original = missing.clone();
        restore_environments(&mut missing, &[env(1, "Local", "other.test")]).unwrap();
        assert_eq!(missing, original);
    }
}
