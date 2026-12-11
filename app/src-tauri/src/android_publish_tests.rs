use super::*;
use std::cell::RefCell;

#[test]
fn restart_recovers_each_publication_window_and_only_its_owned_resource() {
    for (saved_uri, state, already_indexed, expected) in [
        (
            false,
            Row::Pending("owned".into()),
            false,
            vec!["find marker", "discard owned"],
        ),
        (
            true,
            Row::Pending("owned".into()),
            false,
            vec!["look up owned", "discard owned"],
        ),
        (
            true,
            Row::Published("owned".into()),
            false,
            vec!["look up owned", "index owned"],
        ),
        (
            true,
            Row::Published("owned".into()),
            true,
            vec!["look up owned", "index owned"],
        ),
        (false, Row::Missing, false, vec!["find marker"]),
    ] {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::new(root.path().to_owned());
        let mut entry = Entry {
            id: "a".repeat(32),
            uri: saved_uri.then(|| "owned".into()),
            birth: saved_uri.then(|| "fixture-birth".into()),
            record: Record {
                title: "fixture".into(),
                ..Record::default()
            },
        };
        journal.save(&entry).unwrap();
        let operations = RefCell::new(Vec::new());
        let indexed = RefCell::new(usize::from(already_indexed));
        // 新实例模拟进程退出；更新同一个下载 ID 最多产生一条正式记录。
        let journal = Journal::new(root.path().to_owned());
        entry = journal.entries().unwrap().remove(0);
        recover(
            &journal,
            &entry,
            |uri| {
                operations.borrow_mut().push(if uri.is_some() {
                    "look up owned"
                } else {
                    "find marker"
                });
                Ok(state.clone())
            },
            |uri| {
                assert_eq!(uri, "owned");
                operations.borrow_mut().push("discard owned");
                Ok(())
            },
            |item, uri| {
                assert_eq!(item.id, entry.id);
                assert_eq!(uri, "owned");
                operations.borrow_mut().push("index owned");
                *indexed.borrow_mut() = 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(operations.into_inner(), expected);
        assert_eq!(
            indexed.into_inner(),
            usize::from(matches!(state, Row::Published(_)))
        );
        assert!(journal.entries().unwrap().is_empty());
    }
}

#[test]
fn retry_keeps_journal_when_sql_or_provider_is_unavailable() {
    let root = tempfile::tempdir().unwrap();
    let journal = Journal::new(root.path().to_owned());
    let entry = Entry {
        id: "b".repeat(32),
        uri: Some("owned".into()),
        birth: Some("fixture-birth".into()),
        record: Record::default(),
    };
    journal.save(&entry).unwrap();
    assert_eq!(
        recover(
            &journal,
            &entry,
            |_| Ok(Row::Published("owned".into())),
            |_| panic!(),
            |_, _| Err("database busy".into())
        ),
        Err("database busy".into())
    );
    assert_eq!(journal.entries().unwrap(), vec![entry.clone()]);
    assert!(recover(
        &journal,
        &entry,
        |_| Err("provider offline".into()),
        |_| panic!(),
        |_, _| panic!()
    )
    .is_err());
    assert_eq!(journal.entries().unwrap(), vec![entry.clone()]);
    recover(
        &journal,
        &entry,
        |_| Ok(Row::Published("owned".into())),
        |_| panic!(),
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(journal.entries().unwrap().is_empty());
}
