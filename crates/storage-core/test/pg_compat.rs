use storage_core::{
    BLOCK_SIZE, BlockId, Datum, HeapTupleHeader, ItemPointer, PageHeader, PgType,
    SIZEOF_HEAP_TUPLE_HEADER, SlottedPage, compute_page_checksum, decode_heap_tuple,
    encode_heap_tuple,
};

#[test]
fn page_checksum_set_and_verify() {
    let mut page = SlottedPage::new();
    page.insert_tuple(b"hello postgres").unwrap();
    let block_id = BlockId(7);

    page.update_checksum(block_id);
    assert!(page.verify_checksum(block_id));
    assert!(!page.verify_checksum(BlockId(8)));

    page.block_mut().as_bytes_mut()[4096] ^= 0x01;
    assert!(!page.verify_checksum(block_id));
}

#[test]
fn special_space_reserves_aligned_region() {
    let mut page = SlottedPage::with_special_size(12).unwrap();
    assert_eq!(page.special() as usize, BLOCK_SIZE - 16);
    assert_eq!(page.upper(), page.special());
    assert_eq!(page.special_area().len(), 16);

    page.special_area_mut()[0] = 0xAB;
    assert_eq!(page.special_area()[0], 0xAB);
    assert!(page.validate().is_ok());
}

#[test]
fn insert_reuses_deleted_line_pointer() {
    let mut page = SlottedPage::new();
    let s1 = page.insert_tuple(b"one").unwrap();
    let s2 = page.insert_tuple(b"two").unwrap();
    assert_eq!(s1, 1);
    assert_eq!(s2, 2);

    page.delete_tuple(s1).unwrap();
    let s3 = page.insert_tuple(b"three").unwrap();
    assert_eq!(s3, 1);
    assert_eq!(page.slot_count(), 2);
    assert_eq!(page.get_tuple(1).unwrap(), b"three");
    assert_eq!(page.get_tuple(2).unwrap(), b"two");
}

#[test]
fn heap_tuple_header_and_datums_round_trip() {
    let datums = vec![
        Datum::Int4(42),
        Datum::Null,
        Datum::Text("alice".to_string()),
        Datum::Bool(true),
        Datum::Int8(9_000_000_000),
        Datum::Float8(3.25),
    ];
    let types = [
        PgType::Int4,
        PgType::Text,
        PgType::Text,
        PgType::Bool,
        PgType::Int8,
        PgType::Float8,
    ];

    let ctid = ItemPointer::new(0, 1);
    let encoded = encode_heap_tuple(5, 0, ctid, &datums);
    assert!(encoded.len() >= SIZEOF_HEAP_TUPLE_HEADER);

    let (hdr, decoded) = decode_heap_tuple(&encoded, &types).unwrap();
    assert_eq!(hdr.t_xmin, 5);
    assert_eq!(hdr.t_ctid, ctid);
    assert_eq!(hdr.natts(), 6);
    assert!(hdr.has_nulls());
    assert_eq!(decoded, datums);

    let hdr2 = HeapTupleHeader::decode(&encoded).unwrap();
    assert_eq!(hdr, hdr2);
}

#[test]
fn pg_checksum_matches_postgres_reference_vectors() {
    let page = SlottedPage::new();
    let bytes = page.block().as_bytes();

    // Exact pg_checksum_page() outputs for an empty 8 KiB PageInit() page
    assert_eq!(compute_page_checksum(bytes, BlockId(0)), 25952);
    assert_eq!(compute_page_checksum(bytes, BlockId(1)), 25951);
    assert_eq!(compute_page_checksum(bytes, BlockId(42)), 25978);
}

#[test]
fn real_postgres_pg_class_header_decodes_cleanly() {
    // Captured 24-byte PageHeaderData from initdb --data-checksums (base/1/1259 block 0)
    let raw_header: [u8; 24] = [
        0x00, 0x00, 0x00, 0x00, 0x90, 0xd9, 0x5d, 0x01,
        0xbd, 0x10, 0x05, 0x00, 0xd4, 0x00, 0x40, 0x1e,
        0x00, 0x20, 0x04, 0x20, 0x00, 0x00, 0x00, 0x00,
    ];
    let hdr = PageHeader::decode(&raw_header).unwrap();
    assert_eq!(hdr.checksum, 4285);
    assert_eq!(hdr.flags, 0x0005); // PD_HAS_FREE_LINES | PD_ALL_VISIBLE
    assert_eq!(hdr.lower, 212);
    assert_eq!(hdr.upper, 7744);
    assert_eq!(hdr.special, 8192);
    assert_eq!(hdr.pagesize_version, 0x2004);
    assert_eq!(hdr.prune_xid, 0);
}
