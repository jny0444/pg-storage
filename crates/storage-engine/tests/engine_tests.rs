use std::time::{SystemTime, UNIX_EPOCH};
use storage_core::{BlockId, Datum, ItemPointer, PgType, decode_heap_tuple, encode_heap_tuple};
use storage_engine::{
    BufferPool, DiskManager, ForkNum, RelFileNode, TransactionManager, WalManager, WalRecordKind,
};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pg_storage_{name}_{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn disk_and_buffer_pool_persistence_with_checksums() {
    let dir = temp_dir("disk_bp");
    let rel = RelFileNode {
        spc_oid: 1663,
        db_oid: 5,
        rel_oid: 16384,
    };

    {
        let disk = DiskManager::new(&dir).unwrap();
        let mut pool = BufferPool::new(4, disk);
        let (blk, page) = pool.new_page(rel, ForkNum::Main).unwrap();
        assert_eq!(blk, BlockId(0));
        page.insert_tuple(b"persisted-tuple").unwrap();
        pool.unpin_page(rel, ForkNum::Main, blk, true).unwrap();
        pool.flush_all().unwrap();
    }

    let disk = DiskManager::new(&dir).unwrap();
    let mut pool = BufferPool::new(4, disk);
    let page = pool.fetch_page(rel, ForkNum::Main, BlockId(0)).unwrap();
    assert!(page.verify_checksum(BlockId(0)));
    assert_eq!(page.get_tuple(1).unwrap(), b"persisted-tuple");
    pool.unpin_page(rel, ForkNum::Main, BlockId(0), false).unwrap();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wal_recovery_replays_missing_inserts() {
    let dir = temp_dir("wal_rec");
    let rel = RelFileNode {
        spc_oid: 1663,
        db_oid: 5,
        rel_oid: 16385,
    };

    let tuple_bytes = encode_heap_tuple(
        3,
        0,
        ItemPointer::new(0, 1),
        &[Datum::Int4(99), Datum::Text("recovered".into())],
    );

    {
        let mut wal = WalManager::open(&dir).unwrap();
        wal.append(
            3,
            WalRecordKind::HeapInsert {
                rel,
                block_id: 0,
                tuple_bytes: tuple_bytes.clone(),
            },
        )
        .unwrap();
        wal.append(3, WalRecordKind::Commit { xid: 3 }).unwrap();
    }

    let disk = DiskManager::new(&dir).unwrap();
    let mut pool = BufferPool::new(4, disk);
    let wal = WalManager::open(&dir).unwrap();
    wal.recover(&mut pool).unwrap();

    let page = pool.fetch_page(rel, ForkNum::Main, BlockId(0)).unwrap();
    let raw = page.get_tuple(1).unwrap();
    let (hdr, datums) = decode_heap_tuple(&raw, &[PgType::Int4, PgType::Text]).unwrap();
    assert_eq!(hdr.t_xmin, 3);
    assert_eq!(datums, vec![Datum::Int4(99), Datum::Text("recovered".into())]);
    pool.unpin_page(rel, ForkNum::Main, BlockId(0), false).unwrap();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mvcc_visibility_isolates_uncommitted_transactions() {
    let mut tx_mgr = TransactionManager::new();
    let x1 = tx_mgr.begin();
    let x2 = tx_mgr.begin();

    let tuple_bytes = encode_heap_tuple(x1, 0, ItemPointer::new(0, 1), &[Datum::Int4(1)]);
    let (hdr, _) = decode_heap_tuple(&tuple_bytes, &[PgType::Int4]).unwrap();

    // x1 sees its own uncommitted tuple; x2 does not
    let snap1 = tx_mgr.snapshot(x1);
    let snap2 = tx_mgr.snapshot(x2);
    assert!(tx_mgr.is_tuple_visible(&hdr, &snap1));
    assert!(!tx_mgr.is_tuple_visible(&hdr, &snap2));

    // After x1 commits, a new snapshot for x2 sees it
    tx_mgr.commit(x1);
    let snap2_after = tx_mgr.snapshot(x2);
    assert!(tx_mgr.is_tuple_visible(&hdr, &snap2_after));
}
