use super::*;
use crate::collections::{tree, Folder, ItemId, RequestTemplate};
use history::{commit, preview, restore, Selection};

fn whole(version_id: Uuid) -> Selection {
    Selection {
        version_id,
        item_id: None,
        parent_id: None,
    }
}

fn apply(lab: &Lab, selection: Selection) {
    let dir = lab.dir.path();
    let env = BTreeSet::new();
    let p = preview(dir, &lab.store, selection, &env).unwrap();
    assert!(!p.unchanged);
    restore(dir, &lab.store, selection, &env, &p.token).unwrap();
}

fn modify(lab: &Lab, key: CollectionId, f: impl FnOnce(&mut Collection)) {
    let before = lab.store.get(key).unwrap();
    let mut after = before.clone();
    f(&mut after);
    commit(
        lab.dir.path(),
        &lab.store,
        vec![before],
        vec![after],
        "edit",
    )
    .unwrap();
}

fn edit_template(c: &mut Collection, id: ItemId, url: &str) {
    let Some(Item::Request(req)) = tree::find_item_mut(&mut c.items, id) else {
        panic!()
    };
    let RequestTemplate::Http(t) = &mut req.template else {
        panic!()
    };
    t.url_template = url.into();
}

#[test]
fn selective_recovery_preserves_later_work_and_full_recovery_can_be_undone() {
    let mut lab = Lab::new();
    lab.create("Payments", 2);
    let initial = lab.store.list().pop().unwrap();
    let key = initial.id;
    let refund = initial.items[0].id();
    let search = initial.items[1].id();
    let folder = ItemId::new();
    lab.configure(|c| c.enabled = false);
    let dir = lab.dir.path();
    modify(&lab, key, |c| {
        let item = c.items.remove(0);
        c.items.insert(
            0,
            Item::Folder(Folder {
                id: folder,
                name: "Payments".into(),
                items: vec![item],
                expanded: true,
            }),
        );
    });
    modify(&lab, key, |c| {
        edit_template(c, refund, "https://example.test/latest/{{base}}");
        c.variables.insert("base".into(), "old".into());
    });
    lab.allow(refund.0);
    let at_delete = lab.store.get(key).unwrap();
    modify(&lab, key, |c| {
        c.items.remove(0);
    });
    assert!(lab.cfg().allowed_request_ids.is_empty());
    modify(&lab, key, |c| {
        c.variables.insert("base".into(), "new".into());
        edit_template(c, search, "https://example.test/new");
    });
    lab.allow(search.0);
    let after_delete = lab.store.get(key).unwrap();
    let entries = versions::list(dir).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].deleted.len(), 1);
    assert_eq!(entries[0].deleted[0].id, folder.0);
    let full = whole(entries[0].id);
    let only = Selection {
        item_id: Some(folder.0),
        ..full
    };
    lab.store = FileCollectionStore::load(dir.join("collections")).unwrap();
    let p = preview(dir, &lab.store, full, &BTreeSet::new()).unwrap();
    assert_eq!(p.diff.counts["variables"], 1);
    assert_eq!(p.diff.counts["changed"], 1);
    assert_eq!(p.diff.counts["grants"], 1);
    assert_eq!(versions::list(dir).unwrap().len(), 2);
    assert!(restore(dir, &lab.store, only, &BTreeSet::new(), &p.token).is_err());
    apply(&lab, only);
    let recovered = lab.store.get(key).unwrap();
    assert_eq!(recovered.variables, after_delete.variables);
    assert_eq!(recovered.items[1], after_delete.items[0]);
    assert_eq!(
        tree::find_item(&recovered.items, refund),
        tree::find_item(&at_delete.items, refund)
    );
    assert_eq!(lab.cfg().allowed_request_ids, BTreeSet::from([search.0]));
    assert!(preview(dir, &lab.store, only, &BTreeSet::new()).is_err());
    assert!(restore(dir, &lab.store, full, &BTreeSet::new(), &p.token).is_err());
    apply(&lab, full);
    assert!(lab.cfg().allowed_request_ids.is_empty());
    let undo = versions::list(dir).unwrap().remove(0);
    assert_eq!(undo.reason, "restore");
    apply(&lab, whole(undo.id));
    assert_eq!(lab.store.get(key).unwrap(), recovered);
    assert!(lab.cfg().allowed_request_ids.is_empty());
    assert!(!lab.cfg().enabled);
}

#[test]
fn manual_checkpoint_and_noisy_edits_do_not_create_automatic_versions() {
    let lab = Lab::new();
    lab.create("Catalog", 2);
    let dir = lab.dir.path();
    let base = lab.store.catalog_snapshot().pop().unwrap();
    let id = base.collection.id;
    let checkpoint = versions::save(dir, &base, Some("Before experiments".into())).unwrap();
    assert_eq!(base, lab.store.catalog_snapshot()[0]);
    for n in 0..100 {
        modify(&lab, id, |c| {
            c.name = n.to_string();
            c.variables.insert("v".into(), n.to_string());
            c.items.reverse();
            c.pinned = true;
            edit_template(
                c,
                base.collection.items[0].id(),
                &format!("https://example.test/{n}"),
            );
        });
    }
    assert_eq!(versions::list(dir).unwrap().len(), 1);
    let selection = whole(checkpoint);
    let p = preview(dir, &lab.store, selection, &BTreeSet::from(["id".into()])).unwrap();
    assert!(p.missing_variables.is_empty());
    modify(&lab, id, |c| c.items.reverse());
    assert!(restore(
        dir,
        &lab.store,
        selection,
        &BTreeSet::from(["id".into()]),
        &p.token
    )
    .is_err());
    let p = preview(dir, &lab.store, selection, &BTreeSet::new()).unwrap();
    assert_eq!(p.diff.counts["moved"], 2);
    assert!(p.missing_variables.contains("id"));
    apply(&lab, selection);
    let current = lab.store.get(id).unwrap();
    assert_eq!(current.items, base.collection.items);
    assert!(current.pinned);
    assert_eq!(versions::list(dir).unwrap().len(), 2);
}

#[test]
fn deleted_root_restores_after_restart_and_absence_is_reversible() {
    let mut lab = Lab::new();
    lab.create("Archive", 1);
    let dir = lab.dir.path();
    let old = lab.store.list().remove(0);
    lab.allow(old.items[0].id().0);
    commit(dir, &lab.store, vec![old.clone()], vec![], "edit").unwrap();
    lab.store = FileCollectionStore::load(dir.join("collections")).unwrap();
    let selection = whole(versions::list(dir).unwrap()[0].id);
    let token = preview(dir, &lab.store, selection, &BTreeSet::new())
        .unwrap()
        .token;
    apply(&lab, selection);
    assert_eq!(lab.store.get(old.id), Some(old));
    assert!(lab.cfg().allowed_request_ids.is_empty());
    apply(&lab, whole(versions::list(dir).unwrap()[0].id));
    assert!(lab.store.list().is_empty());
    assert!(restore(dir, &lab.store, selection, &BTreeSet::new(), &token).is_err());
    apply(&lab, selection);
    assert_eq!(lab.store.list().len(), 1);
}

#[test]
fn cross_root_restore_requires_both_revisions_and_rejects_a_third_owner() {
    let lab = Lab::new();
    let dir = lab.dir.path();
    let create = |name, n| CollectionId(id(&lab.create(name, n)["collection_id"]).unwrap());
    let a = create("A", 1);
    let b = create("B", 0);
    let c = create("C", 0);
    let move_to = |from, to| {
        let mut src = lab.store.get(from).unwrap();
        let mut dest = lab.store.get(to).unwrap();
        let old = vec![src.clone(), dest.clone()];
        dest.items.append(&mut src.items);
        commit(dir, &lab.store, old, vec![src, dest], "transfer").unwrap();
    };
    move_to(a, b);
    let entry = versions::list(dir).unwrap().remove(0);
    assert!(entry.deleted.is_empty());
    assert_eq!(entry.targets.len(), 2);
    let selection = whole(entry.id);
    let token = preview(dir, &lab.store, selection, &BTreeSet::new())
        .unwrap()
        .token;
    modify(&lab, b, |c| c.name = "B2".into());
    assert!(restore(dir, &lab.store, selection, &BTreeSet::new(), &token).is_err());
    move_to(b, c);
    assert!(
        matches!(preview(dir,&lab.store,selection,&BTreeSet::new()),Err(crate::CoreError::InvalidTarget(m)) if m.contains("in C."))
    );
    assert_eq!(lab.store.get(c).unwrap().items.len(), 1);
    move_to(c, b);
    apply(&lab, selection);
    assert_eq!(lab.store.get(a).unwrap().items.len(), 1);
    assert!(lab.store.get(b).unwrap().items.is_empty());
}

#[test]
fn undoing_a_restore_does_not_offer_to_duplicate_surviving_children() {
    let lab = Lab::new();
    lab.create("Payments", 1);
    let initial = lab.store.catalog_snapshot().remove(0);
    let dir = lab.dir.path();
    let version = versions::save(dir, &initial, None).unwrap();
    modify(&lab, initial.collection.id, |c| {
        let items = std::mem::take(&mut c.items);
        c.items.push(Item::Folder(Folder {
            id: ItemId::new(),
            name: "Refunds".into(),
            items,
            expanded: false,
        }));
    });
    apply(&lab, whole(version));
    let undo = versions::list(dir).unwrap().remove(0);
    assert_eq!(undo.counts["removed"], 1);
    assert_eq!(undo.counts["moved"], 1);
    assert!(undo.deleted.is_empty());
    apply(&lab, whole(undo.id));
    assert!(matches!(&lab.store.list()[0].items[0],Item::Folder(f) if f.items.len()==1));
}

#[test]
fn an_approval_granted_after_preview_requires_another_confirmation() {
    let lab = Lab::new();
    lab.create("Payments", 1);
    let initial = lab.store.catalog_snapshot().remove(0);
    let dir = lab.dir.path();
    let version = versions::save(dir, &initial, None).unwrap();
    let item = initial.collection.items[0].id();
    modify(&lab, initial.collection.id, |c| {
        edit_template(c, item, "https://example.test/changed")
    });
    let selection = whole(version);
    let env = BTreeSet::new();
    let token = preview(dir, &lab.store, selection, &env).unwrap().token;
    lab.allow(item.0);
    assert!(restore(dir, &lab.store, selection, &env, &token).is_err());
    assert!(lab.cfg().allowed_request_ids.contains(&item.0));
    let p = preview(dir, &lab.store, selection, &env).unwrap();
    assert_eq!(p.diff.counts["grants"], 1);
    apply(&lab, selection);
    assert!(lab.cfg().allowed_request_ids.is_empty());
}
