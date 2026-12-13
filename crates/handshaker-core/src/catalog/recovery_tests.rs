use super::*;
use crate::collections::{Folder, ItemId, RequestTemplate};
use history::{commit, preview, restore};

fn current(lab: &Lab) -> Uuid {
    versions::current_id(lab.dir.path()).unwrap().unwrap()
}

fn switch(lab: &Lab, id: Uuid) {
    let dir = lab.dir.path();
    let env = BTreeSet::new();
    let p = preview(dir, &lab.store, id, &env).unwrap();
    assert!(!p.unchanged || current(lab) != id);
    restore(dir, &lab.store, id, &env, &p.token).unwrap();
    assert_eq!(current(lab), id);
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
    let Some(Item::Request(req)) = crate::collections::tree::find_item_mut(&mut c.items, id) else {
        panic!()
    };
    let RequestTemplate::Http(t) = &mut req.template else {
        panic!()
    };
    t.url_template = url.into();
}

fn names(lab: &Lab) -> Vec<String> {
    let mut names: Vec<_> = lab.store.list().into_iter().map(|c| c.name).collect();
    names.sort();
    names
}

#[test]
fn round_trip_and_branch_restore_the_whole_catalog_without_extra_rows() {
    let mut lab = Lab::new();
    let dir = lab.dir.path();
    lab.create("A", 1);
    let b = CollectionId(id(&lab.create("B", 1)["collection_id"]).unwrap());
    lab.create("C", 1);
    let first = current(&lab);
    let old = lab.store.get(b).unwrap();
    lab.allow(old.items[0].id().0);
    commit(dir, &lab.store, vec![old], vec![], "edit").unwrap();
    let second = current(&lab);
    lab.create("D", 1);
    let third = current(&lab);
    let size = versions::list(dir).unwrap().len();
    let p = preview(dir, &lab.store, first, &BTreeSet::new()).unwrap();
    assert_eq!(p.diff.counts["roots_added"], 1);
    assert_eq!(p.diff.counts["roots_removed"], 1);
    assert_eq!(p.targets.len(), 2);
    switch(&lab, first);
    assert_eq!(names(&lab), ["A", "B", "C"]);
    assert!(lab.cfg().allowed_request_ids.is_empty());
    switch(&lab, second);
    assert_eq!(names(&lab), ["A", "C"]);
    switch(&lab, third);
    assert_eq!(names(&lab), ["A", "C", "D"]);
    switch(&lab, first);
    assert_eq!(versions::list(dir).unwrap().len(), size);
    lab.create("E", 1);
    let branch = current(&lab);
    let rows = versions::list(dir).unwrap();
    assert_eq!(rows.len(), size + 1);
    assert_eq!(rows.iter().filter(|v| v.current).count(), 1);
    assert_eq!(
        rows.iter().find(|v| v.id == branch).unwrap().parent_id,
        Some(first)
    );
    assert_eq!(
        rows.iter().find(|v| v.id == second).unwrap().parent_id,
        Some(first)
    );
    lab.store = FileCollectionStore::load(dir.join("collections")).unwrap();
    assert_eq!(current(&lab), branch);
    assert_eq!(names(&lab), ["A", "B", "C", "E"]);
    switch(&lab, third);
    assert_eq!(names(&lab), ["A", "C", "D"]);
    switch(&lab, branch);
    assert_eq!(names(&lab), ["A", "B", "C", "E"]);
    assert_eq!(versions::list(dir).unwrap().len(), size + 1);
}

#[test]
fn manual_point_and_working_edits_survive_navigation_and_restart() {
    let mut lab = Lab::new();
    lab.create("Catalog", 2);
    let dir = lab.dir.path();
    let base = lab.store.catalog_snapshot().pop().unwrap();
    let id = base.collection.id;
    let previous = current(&lab);
    let manual = versions::save(
        dir,
        &lab.store.catalog_snapshot(),
        Some("Before experiments".into()),
    )
    .unwrap();
    let size = versions::list(dir).unwrap().len();
    assert_eq!(base, lab.store.catalog_snapshot()[0]);
    assert_eq!(manual, current(&lab));
    switch(&lab, previous);
    switch(&lab, manual);
    lab.configure(|c| c.enabled = false);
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
    assert_eq!(versions::list(dir).unwrap().len(), size);
    let p = preview(dir, &lab.store, manual, &BTreeSet::from(["id".into()])).unwrap();
    assert!(p.reset && p.missing_variables.is_empty());
    modify(&lab, id, |c| c.items.reverse());
    assert!(restore(
        dir,
        &lab.store,
        manual,
        &BTreeSet::from(["id".into()]),
        &p.token
    )
    .is_err());
    let latest = lab.store.get(id).unwrap();
    switch(&lab, previous);
    assert_eq!(lab.store.get(id).unwrap().items, base.collection.items);
    lab.store = FileCollectionStore::load(dir.join("collections")).unwrap();
    switch(&lab, manual);
    assert_eq!(lab.store.get(id).unwrap(), latest);
    let p = preview(dir, &lab.store, manual, &BTreeSet::new()).unwrap();
    assert_eq!(p.diff.counts["moved"], 2);
    assert!(p.missing_variables.contains("id"));
    assert!(p.reset);
    switch(&lab, manual);
    let now = lab.store.get(id).unwrap();
    assert_eq!(now.items, base.collection.items);
    assert!(now.pinned);
    assert_eq!(versions::list(dir).unwrap().len(), size);
    assert!(!lab.cfg().enabled);
}

#[test]
fn navigating_to_empty_and_back_restores_no_execution_approvals() {
    let mut lab = Lab::new();
    lab.create("Archive", 1);
    let dir = lab.dir.path();
    let old = lab.store.list().remove(0);
    let present = current(&lab);
    lab.allow(old.items[0].id().0);
    commit(dir, &lab.store, vec![old.clone()], vec![], "edit").unwrap();
    let empty = current(&lab);
    let size = versions::list(dir).unwrap().len();
    lab.store = FileCollectionStore::load(dir.join("collections")).unwrap();
    assert!(lab.store.list().is_empty());
    assert_eq!(current(&lab), empty);
    switch(&lab, present);
    assert_eq!(lab.store.get(old.id), Some(old));
    assert!(lab.cfg().allowed_request_ids.is_empty());
    switch(&lab, empty);
    assert!(lab.store.list().is_empty());
    assert_eq!(versions::list(dir).unwrap().len(), size);
}

#[test]
fn restoring_a_transfer_also_reconciles_a_later_third_owner_and_checks_all_live_roots() {
    let lab = Lab::new();
    let dir = lab.dir.path();
    let create = |name, n| CollectionId(id(&lab.create(name, n)["collection_id"]).unwrap());
    let a = create("A", 1);
    let b = create("B", 0);
    let c = create("C", 0);
    let origin = current(&lab);
    let move_to = |from, to| {
        let mut src = lab.store.get(from).unwrap();
        let mut dest = lab.store.get(to).unwrap();
        let old = vec![src.clone(), dest.clone()];
        dest.items.append(&mut src.items);
        commit(dir, &lab.store, old, vec![src, dest], "transfer").unwrap();
    };
    move_to(a, b);
    let middle = current(&lab);
    let token = preview(dir, &lab.store, origin, &BTreeSet::new())
        .unwrap()
        .token;
    modify(&lab, c, |c| c.name = "C2".into());
    assert!(restore(dir, &lab.store, origin, &BTreeSet::new(), &token).is_err());
    move_to(b, c);
    let last = current(&lab);
    for (point, owner) in [(origin, a), (last, c), (middle, b)] {
        switch(&lab, point);
        assert_eq!(lab.store.get(owner).unwrap().items.len(), 1);
        assert_eq!(
            lab.store
                .list()
                .iter()
                .map(|c| c.items.len())
                .sum::<usize>(),
            1
        );
    }
}

#[test]
fn the_next_structural_change_keeps_earlier_field_edits_with_its_parent() {
    let lab = Lab::new();
    lab.create("Payments", 1);
    let initial = lab.store.list().remove(0);
    let id = initial.id;
    let parent = current(&lab);
    modify(&lab, id, |c| {
        c.variables.insert("region".into(), "east".into());
    });
    modify(&lab, id, |c| {
        let items = std::mem::take(&mut c.items);
        c.items.push(Item::Folder(Folder {
            id: ItemId::new(),
            name: "Refunds".into(),
            items,
            expanded: false,
        }));
    });
    let child = current(&lab);
    switch(&lab, parent);
    assert_eq!(lab.store.get(id).unwrap().variables["region"], "east");
    assert_eq!(lab.store.get(id).unwrap().items, initial.items);
    switch(&lab, child);
    assert!(matches!(&lab.store.get(id).unwrap().items[0],Item::Folder(f) if f.items.len()==1));
}

#[test]
fn an_approval_granted_after_preview_requires_another_confirmation() {
    let lab = Lab::new();
    lab.create("Payments", 1);
    let initial = lab.store.catalog_snapshot().remove(0);
    let dir = lab.dir.path();
    let version = current(&lab);
    let item = initial.collection.items[0].id();
    modify(&lab, initial.collection.id, |c| {
        edit_template(c, item, "https://example.test/changed")
    });
    let env = BTreeSet::new();
    let token = preview(dir, &lab.store, version, &env).unwrap().token;
    lab.allow(item.0);
    assert!(restore(dir, &lab.store, version, &env, &token).is_err());
    assert!(lab.cfg().allowed_request_ids.contains(&item.0));
    let p = preview(dir, &lab.store, version, &env).unwrap();
    assert_eq!(p.diff.counts["grants"], 1);
    switch(&lab, version);
    assert!(lab.cfg().allowed_request_ids.is_empty());
}
