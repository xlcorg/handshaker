//! One resolve session. [`Resolution`] runs every `{{var}}` of a request through one
//! accumulator and hands back [`Slot`]s; only a [`Settled`] session reads them or
//! materializes auth. `resolve_request` drives it for gRPC, `http::request::prepare`
//! for HTTP, and [`preview_oauth_token`] for Get token (env scope only). Auth resolves
//! request → collection (folders carry none).
//!
//! Pure except for the `std::env` read inside `EnvVar` auth and the `TokenSource`
//! call for OAuth2 → fully testable via `StaticTokenSource`.

use std::collections::HashMap;

use crate::auth::oauth2::TokenResponse;
use crate::auth::{
    materialize_basic, materialize_env_var, pick_auth_config, AuthCredentials, BasicAuthConfig,
    EnvVarAuthConfig, OAuth2ClientCredentialsConfig, RequestAuth, SavedAuthConfig, TokenSource,
};
use crate::env::Environment;
use crate::error::CoreError;
use crate::grpc::GrpcTarget;
use crate::vars::{resolve_template_with_diagnostics, VariableSet};

use super::{Collection, EffectiveRequest, GrpcTemplate, MetadataRow};

/// A resolved text, readable once from the [`Settled`] session that issued it. Not
/// `Clone`, so no half-resolved string escapes a failed resolve.
#[derive(Debug)]
pub(crate) struct Slot(usize);

/// One resolve, protocol-neutral. `settle` is the gate: only a `Settled` can read a slot
/// or materialize auth, so a request that does not resolve never reads an env var or
/// fetches a token.
pub(crate) struct Resolution<'a> {
    vars: ResolveVars,
    acc: ResolveAcc,
    texts: Vec<String>,
    collection: Option<&'a Collection>,
    active_env: Option<&'a Environment>,
}

impl<'a> Resolution<'a> {
    /// Variables: env over collection. `None` collection = unbound draft.
    pub(crate) fn begin(collection: Option<&'a Collection>, active_env: Option<&'a Environment>) -> Self {
        Self {
            vars: variable_set(collection, active_env),
            acc: ResolveAcc::default(),
            texts: Vec::new(),
            collection,
            active_env,
        }
    }

    pub(crate) fn take(&mut self, template: &str) -> Slot {
        let resolved = self.acc.take(template, &self.vars.as_set());
        self.texts.push(resolved);
        Slot(self.texts.len() - 1)
    }

    /// Enabled rows with a non-empty key, in authored order. Keys literal, values
    /// resolved. Disabled and keyless rows are skipped before resolve, so their vars are
    /// never reported.
    pub(crate) fn rows(&mut self, rows: &[MetadataRow]) -> Vec<(String, Slot)> {
        sendable(rows).map(|row| (row.key.clone(), self.take(&row.value))).collect()
    }

    /// [`Self::rows`] with the key resolved too, for rows that become URL-encoded pairs
    /// (query params, form fields).
    pub(crate) fn pairs(&mut self, rows: &[MetadataRow]) -> Vec<(Slot, Slot)> {
        sendable(rows).map(|row| (self.take(&row.key), self.take(&row.value))).collect()
    }

    /// Resolve the selected scheme's templates in the same accumulator as request fields.
    pub(crate) fn pick_auth(&mut self, request_auth: &RequestAuth) -> AuthPick {
        let collection_auth = self.collection.map(|c| &c.auth);
        let active = self.active_env.map(|e| e.name.as_str());
        match pick_auth_config(request_auth, collection_auth, active) {
            None | Some(SavedAuthConfig::None | SavedAuthConfig::Off) => AuthPick::None,
            Some(SavedAuthConfig::EnvVar(c)) => AuthPick::EnvVar(c.clone()),
            Some(SavedAuthConfig::Basic(c)) => AuthPick::Basic {
                template: c.clone(),
                username: self.take(&c.username),
                password: self.take(&c.password),
            },
            Some(SavedAuthConfig::OAuth2ClientCredentials(c)) => AuthPick::OAuth2(c.clone(), self.oauth_fields(c)),
        }
    }

    /// Env scope only. Collection vars are not a parameter: a name that exists only on
    /// a collection stays unresolved. Get token passes the active environment's map.
    fn env_only(env_vars: &HashMap<String, String>) -> Resolution<'static> {
        Resolution {
            vars: ResolveVars { env: env_vars.clone(), collection: HashMap::new() },
            acc: ResolveAcc::default(),
            texts: Vec::new(),
            collection: None,
            active_env: None,
        }
    }

    /// The same slots [`Settled::materialize`] reads for an OAuth2 config.
    fn oauth_fields(&mut self, config: &OAuth2ClientCredentialsConfig) -> OAuthSlots {
        OAuthSlots {
            token_url: self.take(&config.token_url),
            client_id: self.take(&config.client_id),
            client_secret: self.take(&config.client_secret),
            scopes: config.scopes.iter().map(|s| self.take(s)).collect(),
        }
    }

    /// `Err(ResolveFailed { unresolved, cycle })`, or the settled session.
    pub(crate) fn settle(self) -> Result<Settled<'a>, CoreError> {
        match self.acc.into_failure() {
            Some(err) => Err(err),
            None => Ok(Settled { texts: self.texts, collection: self.collection }),
        }
    }
}

fn sendable(rows: &[MetadataRow]) -> impl Iterator<Item = &MetadataRow> {
    rows.iter().filter(|row| row.enabled && !row.key.is_empty())
}

/// The auth pick, before materialization. Only `Settled::materialize` consumes it.
pub(crate) enum AuthPick {
    None,
    EnvVar(EnvVarAuthConfig),
    Basic { template: BasicAuthConfig, username: Slot, password: Slot },
    OAuth2(OAuth2ClientCredentialsConfig, OAuthSlots),
}

pub(crate) struct OAuthSlots {
    token_url: Slot,
    client_id: Slot,
    client_secret: Slot,
    scopes: Vec<Slot>,
}

pub(crate) struct Settled<'a> {
    texts: Vec<String>,
    collection: Option<&'a Collection>,
}

impl Settled<'_> {
    pub(crate) fn text(&mut self, slot: Slot) -> String {
        std::mem::take(&mut self.texts[slot.0])
    }

    pub(crate) fn default_tls(&self) -> bool {
        self.collection.is_some_and(|c| c.default_tls)
    }

    pub(crate) fn skip_verify(&self) -> bool {
        self.collection.is_some_and(|c| c.skip_tls_verify)
    }

    fn grpc_target(
        &mut self,
        address: Slot,
        template: &str,
        tls_override: Option<bool>,
    ) -> Result<GrpcTarget, CoreError> {
        let address = self.text(address);
        let tls = tls_override.unwrap_or(self.default_tls());
        // A variable may supply a host or a full authority. Choose the default
        // port after resolving TLS, including when it comes from the collection.
        // A literal draft still requires an explicit port.
        if address != template {
            GrpcTarget::with_default_port(&address, tls, self.skip_verify())
        } else {
            GrpcTarget::new(address, tls, self.skip_verify())
        }
    }

    /// Only the original templates go into the auth report.
    pub(crate) async fn materialize(&mut self, pick: AuthPick, tokens: &dyn TokenSource) -> Result<CallAuth, CoreError> {
        let (header, oauth, picked) = match pick {
            AuthPick::None => (None, None, None),
            AuthPick::EnvVar(c) => (Some(materialize_env_var(&c)?), None, Some(SavedAuthConfig::EnvVar(c))),
            AuthPick::Basic { template, username, password } => {
                let creds = materialize_basic(&self.text(username), &self.text(password))?;
                (Some(creds), None, Some(SavedAuthConfig::Basic(template)))
            }
            AuthPick::OAuth2(template, slots) => {
                let cfg = self.oauth_resolved(&template, slots);
                let creds = tokens.header_for(&cfg).await?;
                (Some(creds), Some(cfg), Some(SavedAuthConfig::OAuth2ClientCredentials(template)))
            }
        };
        Ok(CallAuth { header, oauth, picked })
    }

    fn oauth_resolved(
        &mut self,
        template: &OAuth2ClientCredentialsConfig,
        slots: OAuthSlots,
    ) -> OAuth2ClientCredentialsConfig {
        OAuth2ClientCredentialsConfig {
            token_url: self.text(slots.token_url),
            client_id: self.text(slots.client_id),
            client_secret: self.text(slots.client_secret),
            scopes: slots.scopes.into_iter().map(|s| self.text(s)).collect(),
            header_name: template.header_name.clone(),
            prefix: template.prefix.clone(),
            environments: template.environments.clone(),
        }
    }
}

/// Get token. Resolves the OAuth2 templates against `env_vars` only — there is no
/// collection argument — in one session, reading the same slots [`Settled::materialize`]
/// reads, then asks `tokens` for a fresh token. The resolved client secret is an
/// argument to that fetch and is not part of the returned token.
pub async fn preview_oauth_token(
    config: &OAuth2ClientCredentialsConfig,
    env_vars: &HashMap<String, String>,
    tokens: &dyn TokenSource,
) -> Result<TokenResponse, CoreError> {
    let mut session = Resolution::env_only(env_vars);
    let slots = session.oauth_fields(config);
    let mut settled = session.settle()?;
    let resolved = settled.oauth_resolved(config, slots);
    tokens.fetch_token(&resolved).await
}

/// The auth a call carries: the header to send, the resolved OAuth2 config whose cached
/// token the unauthenticated rule may drop, and the pick in **template** form for the
/// report (resolved secrets never reach it). Built only by `Settled::materialize`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallAuth {
    header: Option<AuthCredentials>,
    oauth: Option<OAuth2ClientCredentialsConfig>,
    picked: Option<SavedAuthConfig>,
}

impl CallAuth {
    pub(crate) fn header(&self) -> Option<&AuthCredentials> {
        self.header.as_ref()
    }

    pub(crate) fn oauth(&self) -> Option<&OAuth2ClientCredentialsConfig> {
        self.oauth.as_ref()
    }

    pub(crate) fn into_picked(self) -> Option<SavedAuthConfig> {
        self.picked
    }
}

/// Resolve one request. `collection` is `None` for an unbound draft (no collection
/// vars, no collection auth, TLS defaults `false`/`false`). `active_env` is `None`
/// for "No environment". `tokens` materializes an OAuth2 header if the picked auth
/// config is OAuth2 (real `Oauth2TokenProvider` in production, `StaticTokenSource`
/// in tests).
pub(crate) async fn resolve_request(
    request: &GrpcTemplate,
    collection: Option<&Collection>,
    active_env: Option<&Environment>,
    tokens: &dyn TokenSource,
) -> Result<EffectiveRequest, CoreError> {
    resolve_request_scoped(request, collection, active_env, tokens, true).await
}

/// [`resolve_request`] minus the body — **Open** of a client-streaming / bidi call, where
/// nothing is sent at Open and the body is resolved per **Send message** instead
/// ([`resolve_body`]). Address, metadata and auth resolve and materialize exactly as in
/// `resolve_request`; `body_json` comes back empty and is never sent.
pub(crate) async fn resolve_request_without_body(
    request: &GrpcTemplate,
    collection: Option<&Collection>,
    active_env: Option<&Environment>,
    tokens: &dyn TokenSource,
) -> Result<EffectiveRequest, CoreError> {
    resolve_request_scoped(request, collection, active_env, tokens, false).await
}

async fn resolve_request_scoped(
    request: &GrpcTemplate,
    collection: Option<&Collection>,
    active_env: Option<&Environment>,
    tokens: &dyn TokenSource,
    with_body: bool,
) -> Result<EffectiveRequest, CoreError> {
    let mut r = Resolution::begin(collection, active_env);
    let address = r.take(&request.address_template);
    let body = with_body.then(|| r.take(&request.body_template));
    let metadata = r.rows(&request.metadata);
    let request_auth = RequestAuth::from_grpc(&request.auth);
    let pick = r.pick_auth(&request_auth);
    let mut s = r.settle()?;

    let target = s.grpc_target(address, &request.address_template, request.tls_override)?;
    let body_json = body.map(|b| s.text(b)).unwrap_or_default();
    // Last enabled row wins on a duplicate key.
    let metadata: HashMap<String, String> = metadata.into_iter().map(|(k, v)| (k, s.text(v))).collect();
    let auth = s.materialize(pick, tokens).await?;

    Ok(EffectiveRequest {
        target,
        service: request.service.clone(),
        method: request.method.clone(),
        body_json,
        metadata,
        auth,
    })
}

pub(crate) fn resolve_probe_target(
    address_template: &str,
    tls_override: Option<bool>,
    collection: Option<&Collection>,
    active_env: Option<&Environment>,
) -> Result<GrpcTarget, CoreError> {
    let mut r = Resolution::begin(collection, active_env);
    let address = r.take(address_template);
    let mut s = r.settle()?;
    s.grpc_target(address, address_template, tls_override)
}

/// Body-only resolve for a **Send message** on an open stream call: the body template
/// against the env/collection vars of *this* moment, through the same accumulator as
/// [`resolve_request`] (every unresolved `{{var}}` reported at once, same
/// `ResolveFailed` diagnosis). No auth pick and no materialization — those happened at
/// Open and are not repeated per message.
pub(crate) fn resolve_body(
    body_template: &str,
    collection: Option<&Collection>,
    active_env: Option<&Environment>,
) -> Result<String, CoreError> {
    let mut r = Resolution::begin(collection, active_env);
    let body = r.take(body_template);
    Ok(r.settle()?.text(body))
}

/// The `{{var}}` sources of one resolve — env over collection — as owned maps.
/// `VariableSet` borrows `&HashMap`s (resolution is order-agnostic) while the stored maps
/// are `IndexMap`, so this is the one place they are converted; the maps are tiny.
struct ResolveVars {
    env: HashMap<String, String>,
    collection: HashMap<String, String>,
}

impl ResolveVars {
    fn as_set(&self) -> VariableSet<'_> {
        VariableSet { env: &self.env, collection: &self.collection }
    }
}

/// Collect the variables a resolve runs against: `None` collection = an unbound draft
/// (no collection vars), `None` env = "No environment".
fn variable_set(collection: Option<&Collection>, active_env: Option<&Environment>) -> ResolveVars {
    ResolveVars {
        env: active_env
            .map(|e| e.variables.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        collection: collection
            .map(|c| c.variables.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
    }
}

/// Accumulates unresolved vars (deduped, encounter order) + first cycle across fields.
#[derive(Default)]
struct ResolveAcc {
    unresolved: Vec<String>,
    cycle: Option<Vec<String>>,
}

impl ResolveAcc {
    fn take(&mut self, template: &str, vars: &VariableSet<'_>) -> String {
        let report = resolve_template_with_diagnostics(template, vars);
        for v in report.unresolved_vars {
            if !self.unresolved.iter().any(|n| n == &v) {
                self.unresolved.push(v);
            }
        }
        if self.cycle.is_none() {
            self.cycle = report.cycle_chain;
        }
        report.resolved
    }

    fn into_failure(self) -> Option<CoreError> {
        if self.cycle.is_some() || !self.unresolved.is_empty() {
            Some(CoreError::ResolveFailed { unresolved: self.unresolved, cycle: self.cycle })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthCredentials, EnvVarAuthConfig, OAuth2ClientCredentialsConfig, SavedAuthConfig, StaticTokenSource, TokenSource};
    use crate::collections::ids::CollectionId;
    use crate::collections::MetadataRow;
    use crate::error::CoreError;
    use async_trait::async_trait;
    use indexmap::IndexMap;
    use uuid::Uuid;

    fn static_tokens(value: &str) -> StaticTokenSource {
        StaticTokenSource {
            header: AuthCredentials { header_name: "authorization".into(), header_value: value.into() },
        }
    }

    fn env(name: &str, kv: &[(&str, &str)]) -> Environment {
        Environment {
            name: name.to_string(),
            variables: kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            color: None,
            postman_source: None,
        }
    }

    fn base_collection(vars: &[(&str, &str)]) -> Collection {
        Collection {
            id: CollectionId(Uuid::from_u128(1)),
            name: "c".into(),
            items: vec![],
            variables: vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            auth: SavedAuthConfig::None,
            default_tls: false,
            skip_tls_verify: false,
            pinned: false,
            description: None,
            created_at: 0.0,
            expanded: false,
            links: vec![],
        }
    }

    fn base_request() -> GrpcTemplate {
        GrpcTemplate {
            address_template: "{{host}}".into(),
            service: "pkg.Svc".into(),
            method: "Do".into(),
            body_template: r#"{"id":"{{uid}}"}"#.into(),
            metadata: vec![],
            auth: SavedAuthConfig::None,
            tls_override: None,
        }
    }

    fn env_var_auth(env_var: &str) -> SavedAuthConfig {
        SavedAuthConfig::EnvVar(EnvVarAuthConfig {
            env_var: env_var.into(),
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec![],
        })
    }

    struct FakeTokens;
    #[async_trait]
    impl TokenSource for FakeTokens {
        async fn header_for(
            &self,
            _cfg: &OAuth2ClientCredentialsConfig,
        ) -> Result<AuthCredentials, CoreError> {
            Ok(AuthCredentials { header_name: "authorization".into(), header_value: "Bearer t".into() })
        }
        fn invalidate(&self, _cfg: &OAuth2ClientCredentialsConfig) {}
    }

    fn req_with_auth(auth: SavedAuthConfig) -> GrpcTemplate {
        GrpcTemplate {
            address_template: "h:50051".into(),
            service: "pkg.Svc".into(),
            method: "Do".into(),
            body_template: "{}".into(),
            metadata: vec![],
            auth,
            tls_override: None,
        }
    }

    fn oauth_template() -> SavedAuthConfig {
        SavedAuthConfig::OAuth2ClientCredentials(OAuth2ClientCredentialsConfig {
            token_url: "https://idp/token".into(),
            client_id: "cid".into(),
            client_secret: "{{sec}}".into(),
            scopes: vec![],
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec![],
        })
    }

    fn env_with_sec() -> Environment {
        let mut variables = IndexMap::new();
        variables.insert("sec".to_string(), "s3cr3t".to_string());
        Environment { name: "dev".into(), variables, color: None, postman_source: None }
    }

    fn coll_with_auth(auth: SavedAuthConfig) -> Collection {
        Collection {
            id: CollectionId(Uuid::from_u128(9)),
            name: "C".into(),
            items: vec![],
            variables: IndexMap::new(),
            auth,
            default_tls: false,
            skip_tls_verify: false,
            pinned: false,
            description: None,
            created_at: 0.0,
            expanded: false,
            links: vec![],
        }
    }

    #[tokio::test]
    async fn basic_resolves_for_http_and_grpc_but_reports_only_the_authored_templates() {
        use crate::collections::HttpTemplate;
        use crate::http::{request::prepare, HttpBody, HttpMethod};
        use crate::send::tests::NoBuiltins;

        let basic = SavedAuthConfig::Basic(BasicAuthConfig {
            username: "{{user}}".into(),
            password: "{{pass}}".into(),
            environments: vec![],
        });
        let mut coll = base_collection(&[("user", "foo"), ("pass", "overridden")]);
        coll.auth = basic.clone();
        let active = env("dev", &[("pass", "bar")]);
        let req = req_with_auth(SavedAuthConfig::None);
        let grpc = resolve_request(&req, Some(&coll), Some(&active), &FakeTokens).await.unwrap();
        assert_eq!(grpc.auth.header().unwrap().header_value, "Basic Zm9vOmJhcg==");
        assert_eq!(grpc.auth.into_picked(), Some(basic.clone()));

        let template = HttpTemplate {
            method: HttpMethod::Get,
            url_template: "https://example.test".into(),
            query: vec![],
            headers: vec![],
            body: HttpBody::None,
            auth: RequestAuth::Override(basic.clone()),
            import_review: None,
        };
        let http = prepare(&template, Some(&coll), Some(&active), &FakeTokens, &NoBuiltins, None, None)
            .await
            .unwrap();
        assert_eq!(http.request.headers, [("authorization".to_string(), "Basic Zm9vOmJhcg==".to_string())]);
        assert_eq!(http.auth.into_picked(), Some(basic));
    }

    #[tokio::test]
    async fn basic_errors_do_not_echo_resolved_credentials() {
        let req = req_with_auth(SavedAuthConfig::Basic(BasicAuthConfig {
            username: "{{user}}".into(),
            password: "{{pass}}".into(),
            environments: vec![],
        }));
        let missing = resolve_request(&req, None, None, &FakeTokens).await.unwrap_err();
        assert!(matches!(missing, CoreError::ResolveFailed { unresolved, .. } if unresolved == ["user", "pass"]));
        let active = env("dev", &[("user", "bad:name"), ("pass", "hidden")]);
        let invalid = resolve_request(&req, None, Some(&active), &FakeTokens).await.unwrap_err();
        assert!(matches!(invalid, CoreError::Auth(_)));
        assert!(!invalid.to_string().contains("bad:name"));
        assert!(!invalid.to_string().contains("hidden"));
    }

    #[tokio::test]
    async fn portless_host_variables_follow_collection_tls_but_literals_stay_strict() {
        let mut coll = base_collection(&[("host", "example.test")]);
        coll.default_tls = true;
        let mut req = req_with_auth(SavedAuthConfig::None);
        req.address_template = "{{host}}".into();
        let probe = resolve_probe_target(&req.address_template, None, Some(&coll), None).unwrap();
        let sent = resolve_request(&req, Some(&coll), None, &FakeTokens).await.unwrap();
        assert_eq!(sent.target, probe);
        assert_eq!(probe.address, "example.test:443");
        assert!(probe.tls);

        assert!(matches!(
            resolve_probe_target("example.test", None, Some(&coll), None),
            Err(CoreError::InvalidTarget(_))
        ));
    }

    #[tokio::test]
    async fn resolves_address_and_body_env_over_collection() {
        let coll = base_collection(&[("host", "coll:1"), ("uid", "cuid")]);
        let active = env("prod", &[("host", "api:443")]);
        let mut req = base_request();
        req.metadata = vec![MetadataRow {
            key: "x-trace".into(),
            value: "{{uid}}".into(),
            enabled: true,
        }];
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert_eq!(eff.target.address, "api:443"); // env wins
        assert_eq!(eff.body_json, r#"{"id":"cuid"}"#); // collection fills uid
        assert_eq!(eff.metadata.get("x-trace"), Some(&"cuid".to_string()));
    }

    #[tokio::test]
    async fn disabled_and_keyless_metadata_rows_are_skipped() {
        let coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        let active = env("prod", &[]);
        let mut req = base_request();
        req.metadata = vec![
            MetadataRow { key: "on".into(), value: "1".into(), enabled: true },
            MetadataRow { key: "off".into(), value: "2".into(), enabled: false },
            MetadataRow { key: "".into(), value: "{{missing}}".into(), enabled: true },
        ];
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert_eq!(eff.metadata, HashMap::from([("on".to_string(), "1".to_string())]));
    }

    #[tokio::test]
    async fn resolve_failure_reports_all_unresolved_at_once() {
        let coll = base_collection(&[]); // nothing defined
        let active = env("prod", &[]);
        let mut req = base_request();
        req.address_template = "{{host}}".into();
        req.body_template = r#"{"id":"{{uid}}","x":"{{host}}"}"#.into();
        req.metadata = vec![MetadataRow { key: "k".into(), value: "{{tok}}".into(), enabled: true }];
        let tokens = static_tokens("Bearer X");
        match resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap_err() {
            CoreError::ResolveFailed { unresolved, cycle } => {
                assert_eq!(cycle, None);
                // deduped, encounter order across address, body, metadata
                assert_eq!(unresolved, vec!["host".to_string(), "uid".to_string(), "tok".to_string()]);
            }
            other => panic!("expected ResolveFailed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn resolve_failure_reports_cycle() {
        let mut coll = base_collection(&[]);
        coll.variables.insert("a".into(), "{{b}}".into());
        coll.variables.insert("b".into(), "{{a}}".into());
        let active = env("prod", &[]);
        let mut req = base_request();
        req.address_template = "{{a}}".into();
        req.body_template = "{}".into();
        let tokens = static_tokens("Bearer X");
        match resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap_err() {
            CoreError::ResolveFailed { cycle: Some(chain), .. } => {
                assert_eq!(chain.first(), chain.last());
            }
            other => panic!("expected ResolveFailed cycle, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn builtin_in_body_is_not_unresolved() {
        let coll = base_collection(&[("host", "h:1")]);
        let active = env("prod", &[]);
        let mut req = base_request();
        req.body_template = r#"{"id":"{{$guid}}"}"#.into();
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert_eq!(eff.body_json, r#"{"id":"{{$guid}}"}"#); // left literal for send-time expansion
    }

    #[tokio::test]
    async fn tls_override_beats_collection_default() {
        let mut coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        coll.default_tls = false;
        let active = env("prod", &[]);
        let mut req = base_request();
        req.tls_override = Some(true);
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert!(eff.target.tls);
    }

    #[tokio::test]
    async fn auth_nearest_some_wins_request_over_collection() {
        let var = "HANDSHAKER_TEST_AUTH_TASK5_REQ";
        std::env::set_var(var, "rtoken");
        let mut coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        coll.auth = env_var_auth("SHOULD_NOT_BE_USED");
        let mut req = base_request();
        req.auth = env_var_auth(var);
        let active = env("prod", &[]);
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert_eq!(eff.auth.header().unwrap().header_value, "Bearer rtoken");
        std::env::remove_var(var);
    }

    #[tokio::test]
    async fn auth_falls_back_to_collection() {
        let var = "HANDSHAKER_TEST_AUTH_TASK5_COLL";
        std::env::set_var(var, "ctoken");
        let mut coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        coll.auth = env_var_auth(var);
        let req = base_request(); // no auth on request → collection's used
        let active = env("prod", &[]);
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert_eq!(eff.auth.header().unwrap().header_value, "Bearer ctoken");
        std::env::remove_var(var);
    }

    #[tokio::test]
    async fn no_auth_config_anywhere_is_unauthenticated() {
        let coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        let active = env("prod", &[]);
        let req = base_request();
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert!(eff.auth.header().is_none());
    }

    #[tokio::test]
    async fn no_active_env_means_empty_env_vars() {
        // host comes from collection; no env → env map empty.
        let coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        let req = base_request();
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), None, &tokens).await.unwrap();
        assert_eq!(eff.target.address, "h:1");
        assert!(eff.auth.header().is_none());
    }

    #[tokio::test]
    async fn collection_auth_scoped_to_prod_is_skipped_in_other_env() {
        use crate::auth::EnvVarAuthConfig;

        std::env::set_var("HS_TEST_PROD_TOKEN", "secret");
        // Build a collection whose auth is a prod-scoped env-var Bearer config.
        let mut collection = base_collection(&[("host", "h:1"), ("uid", "u")]);
        collection.auth = SavedAuthConfig::EnvVar(EnvVarAuthConfig {
            env_var: "HS_TEST_PROD_TOKEN".into(),
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec!["prod".into()],
        });
        let request = base_request(); // auth: SavedAuthConfig::None

        let dev = env("dev", &[]);
        let prod = env("prod", &[]);
        let tokens = static_tokens("Bearer X");

        // dev ⇒ gated out ⇒ no auth header.
        let eff_dev = resolve_request(&request, Some(&collection), Some(&dev), &tokens).await.unwrap();
        assert!(eff_dev.auth.header().is_none());
        // prod ⇒ active ⇒ header present.
        let eff_prod = resolve_request(&request, Some(&collection), Some(&prod), &tokens).await.unwrap();
        assert_eq!(eff_prod.auth.header().unwrap().header_value, "Bearer secret");

        std::env::remove_var("HS_TEST_PROD_TOKEN");
    }

    #[tokio::test]
    async fn resolves_unbound_draft_with_no_collection() {
        // No collection: empty collection vars, no collection auth, verify on (skip=false).
        let active = env("prod", &[("host", "api:443")]);
        let mut req = base_request();
        req.address_template = "{{host}}".into();
        req.body_template = "{}".into();
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, None, Some(&active), &tokens).await.unwrap();
        assert_eq!(eff.target.address, "api:443");
        assert!(!eff.target.skip_verify);
        assert!(eff.auth.header().is_none());
    }

    #[tokio::test]
    async fn oauth_config_wins_and_is_materialized_via_token_source() {
        let mut coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        coll.auth = SavedAuthConfig::OAuth2ClientCredentials(OAuth2ClientCredentialsConfig {
            token_url: "https://idp/token".into(),
            client_id: "cid".into(),
            client_secret: "sec".into(),
            scopes: vec![],
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec![],
        });
        let active = env("prod", &[]);
        let req = base_request();
        let tokens = static_tokens("Bearer TOK");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert_eq!(eff.auth.header().unwrap().header_value, "Bearer TOK");
        assert!(eff.auth.oauth().is_some());
    }

    #[tokio::test]
    async fn oauth_fields_resolve_against_vars_before_token_source() {
        // client_secret is a {{var}} — resolved in core, so the cache key uses the value.
        let mut coll = base_collection(&[("host", "h:1"), ("uid", "u"), ("sec", "S3CRET")]);
        coll.auth = SavedAuthConfig::OAuth2ClientCredentials(OAuth2ClientCredentialsConfig {
            token_url: "https://idp/token".into(),
            client_id: "cid".into(),
            client_secret: "{{sec}}".into(),
            scopes: vec![],
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec![],
        });
        let active = env("prod", &[]);
        let req = base_request();
        let tokens = static_tokens("Bearer TOK");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert_eq!(eff.auth.oauth().unwrap().client_secret, "S3CRET"); // resolved, not "{{sec}}"
    }

    #[tokio::test]
    async fn unresolved_var_in_oauth_field_is_resolve_failure() {
        let mut coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        coll.auth = SavedAuthConfig::OAuth2ClientCredentials(OAuth2ClientCredentialsConfig {
            token_url: "{{missing_url}}".into(),
            client_id: "cid".into(),
            client_secret: "sec".into(),
            scopes: vec![],
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec![],
        });
        let active = env("prod", &[]);
        let req = base_request();
        let tokens = static_tokens("Bearer TOK");
        match resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap_err() {
            CoreError::ResolveFailed { unresolved, .. } => {
                assert!(unresolved.contains(&"missing_url".to_string()));
            }
            other => panic!("expected ResolveFailed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn bound_draft_honors_collection_skip_tls_verify() {
        let mut coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        coll.default_tls = true;
        coll.skip_tls_verify = true;
        let active = env("prod", &[]);
        let req = base_request();
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert!(eff.target.tls);
        assert!(eff.target.skip_verify); // was hardcoded false on the old frontend Send path
    }

    #[tokio::test]
    async fn none_tls_override_inherits_collection_default_tls() {
        // The frozen-TLS bug: a saved request with tls_override=None must inherit the
        // collection's default_tls, not fall back to plaintext.
        let mut coll = base_collection(&[("host", "h:1"), ("uid", "u")]);
        coll.default_tls = true;
        let active = env("prod", &[]);
        let mut req = base_request();
        req.tls_override = None;
        let tokens = static_tokens("Bearer X");
        let eff = resolve_request(&req, Some(&coll), Some(&active), &tokens).await.unwrap();
        assert!(eff.target.tls); // inherited from collection.default_tls
    }

    #[tokio::test]
    async fn picked_auth_is_request_config_in_template_form() {
        let req = req_with_auth(oauth_template());
        let env = env_with_sec();
        let eff = resolve_request(&req, None, Some(&env), &FakeTokens).await.unwrap();
        // Template form: client_secret stays "{{sec}}", never the resolved value.
        assert_eq!(eff.auth.into_picked(), Some(oauth_template()));
    }

    #[tokio::test]
    async fn picked_auth_falls_back_to_collection_config() {
        let req = req_with_auth(SavedAuthConfig::None);
        let coll = coll_with_auth(oauth_template());
        let env = env_with_sec();
        let eff = resolve_request(&req, Some(&coll), Some(&env), &FakeTokens).await.unwrap();
        assert_eq!(eff.auth.into_picked(), Some(oauth_template()));
    }

    #[tokio::test]
    async fn picked_auth_none_when_env_gate_skips_all_configs() {
        let mut auth = oauth_template();
        if let SavedAuthConfig::OAuth2ClientCredentials(c) = &mut auth {
            c.environments = vec!["prod".into()];
        }
        let req = req_with_auth(auth);
        let env = Environment { name: "dev".into(), variables: IndexMap::new(), color: None, postman_source: None };
        let eff = resolve_request(&req, None, Some(&env), &FakeTokens).await.unwrap();
        assert!(eff.auth.header().is_none());
        assert_eq!(eff.auth.into_picked(), None);
    }

    #[tokio::test]
    async fn picked_auth_none_when_unauthenticated() {
        let req = req_with_auth(SavedAuthConfig::None);
        let eff = resolve_request(&req, None, None, &FakeTokens).await.unwrap();
        assert_eq!(eff.auth.into_picked(), None);
    }

    fn oauth_cfg(token_url: &str, client_id: &str, client_secret: &str, scopes: &[&str]) -> OAuth2ClientCredentialsConfig {
        OAuth2ClientCredentialsConfig {
            token_url: token_url.into(),
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec![],
        }
    }

    fn env_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
    }

    /// Records `fetch_token` and panics if the preview builds a header instead.
    struct PreviewTokens {
        calls: std::sync::Mutex<Vec<OAuth2ClientCredentialsConfig>>,
    }

    impl PreviewTokens {
        fn new() -> Self {
            Self { calls: std::sync::Mutex::new(Vec::new()) }
        }
    }

    #[async_trait]
    impl TokenSource for PreviewTokens {
        async fn header_for(
            &self,
            _cfg: &OAuth2ClientCredentialsConfig,
        ) -> Result<AuthCredentials, CoreError> {
            panic!("oauth preview fetches a token; it does not build a header");
        }
        fn invalidate(&self, _cfg: &OAuth2ClientCredentialsConfig) {}
        async fn fetch_token(
            &self,
            cfg: &OAuth2ClientCredentialsConfig,
        ) -> Result<crate::auth::oauth2::TokenResponse, CoreError> {
            self.calls.lock().unwrap().push(cfg.clone());
            Ok(crate::auth::oauth2::TokenResponse {
                access_token: "preview-token".into(),
                expires_in: crate::auth::oauth2::ExpiresIn::from_token_json(&serde_json::json!({
                    "expires_in": 90
                }))
                .unwrap(),
            })
        }
    }

    #[tokio::test]
    async fn oauth_preview_env_var_resolves_collection_var_does_not_cycle_is_whole() {
        let tokens = PreviewTokens::new();

        // An env var resolves, and the fake token source is the only fetch. The
        // resolved secret reaches that fetch and is not on the returned token.
        let env = env_map(&[("id", "from-env"), ("sec", "S3CRET"), ("scope", "read")]);
        let cfg = oauth_cfg("https://idp/token", "{{id}}", "{{sec}}", &["{{scope}}"]);
        let preview = preview_oauth_token(&cfg, &env, &tokens).await.unwrap();
        assert_eq!(preview.access_token, "preview-token");
        assert_eq!(preview.expires_in.secs(), 90);
        assert!(!format!("{preview:?}").contains("S3CRET"));
        let calls = tokens.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1, "one fetch");
        assert_eq!(calls[0].client_id, "from-env");
        assert_eq!(calls[0].client_secret, "S3CRET");
        assert_eq!(calls[0].scopes, vec!["read".to_string()]);
        assert_eq!(calls[0].token_url, "https://idp/token");

        // `coll_secret` is not in the env map, and preview has no collection argument.
        let env = env_map(&[("id", "from-env")]);
        let cfg = oauth_cfg("https://idp/token", "{{id}}", "{{coll_secret}}", &[]);
        match preview_oauth_token(&cfg, &env, &tokens).await.unwrap_err() {
            CoreError::ResolveFailed { unresolved, cycle } => {
                assert_eq!(cycle, None);
                assert_eq!(unresolved, vec!["coll_secret".to_string()]);
            }
            other => panic!("expected ResolveFailed, got {other:?}"),
        }
        assert_eq!(tokens.calls.lock().unwrap().len(), 1, "an unresolved collection var does not fetch");

        // The cycle comes back as the chain, not a joined name list.
        let env = env_map(&[("a", "{{b}}"), ("b", "{{a}}")]);
        let cfg = oauth_cfg("{{a}}", "cid", "sec", &[]);
        match preview_oauth_token(&cfg, &env, &tokens).await.unwrap_err() {
            CoreError::ResolveFailed { cycle: Some(chain), unresolved } => {
                assert_eq!(chain, vec!["a".to_string(), "b".to_string(), "a".to_string()]);
                assert!(unresolved.is_empty());
            }
            other => panic!("expected the whole cycle, got {other:?}"),
        }
        assert_eq!(tokens.calls.lock().unwrap().len(), 1, "a cycle does not fetch");
    }
}
