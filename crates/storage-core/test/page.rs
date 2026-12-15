use storage_core::page::{
    ITEM_ID_SIZE, ItemId, ItemIdFlags, PageHeader, PageHeaderError, max_align,
};

#[test]
fn page_header_round_trip() {
    let header = PageHeader {
        lsn: 123456,
        checksum: 42,
        flags: 3,
        lower: 40,
        upper: 4000,
        special: 8192,
        pagesize_version: 0x2004,
        prune_xid: 98765,
    };

    let encoded = header.encode();
    let decoded = PageHeader::decode(&encoded).unwrap();

    assert_eq!(decoded, header);
}

#[test]
fn new_page_header_has_expected_values() {
    let header = PageHeader::new();

    assert_eq!(header.lsn, 0);
    assert_eq!(header.checksum, 0);
    assert_eq!(header.flags, 0);
    assert_eq!(header.lower, 24);
    assert_eq!(header.upper, 8192);
    assert_eq!(header.special, 8192);
    assert_eq!(header.pagesize_version, 0x2004);
    assert_eq!(header.prune_xid, 0);
}

#[test]
fn encoded_header_is_exactly_24_bytes() {
    let header = PageHeader::new();

    assert_eq!(header.encode().len(), 24);
}

#[test]
fn decode_rejects_short_input() {
    let bytes = [0u8; 23];

    let result = PageHeader::decode(&bytes);

    assert_eq!(result, Err(PageHeaderError::InvalidSize { actual: 23 }));
}

#[test]
fn decode_rejects_long_input() {
    let bytes = [0u8; 25];

    let result = PageHeader::decode(&bytes);

    assert_eq!(result, Err(PageHeaderError::InvalidSize { actual: 25 }));
}

#[test]
fn header_fields_are_written_at_correct_offsets() {
    let header = PageHeader {
        lsn: 0x0000_0001_0000_0009,
        checksum: 2,
        flags: 3,
        lower: 4,
        upper: 5,
        special: 6,
        pagesize_version: 7,
        prune_xid: 8,
    };

    let bytes = header.encode();

    assert_eq!(&bytes[0..4], &1u32.to_ne_bytes());
    assert_eq!(&bytes[4..8], &9u32.to_ne_bytes());
    assert_eq!(&bytes[8..10], &2u16.to_ne_bytes());
    assert_eq!(&bytes[10..12], &3u16.to_ne_bytes());
    assert_eq!(&bytes[12..14], &4u16.to_ne_bytes());
    assert_eq!(&bytes[14..16], &5u16.to_ne_bytes());
    assert_eq!(&bytes[16..18], &6u16.to_ne_bytes());
    assert_eq!(&bytes[18..20], &7u16.to_ne_bytes());
    assert_eq!(&bytes[20..24], &8u32.to_ne_bytes());
}

#[test]
fn item_id_round_trip() {
    let item = ItemId {
        offset: 8128,
        flags: ItemIdFlags::Normal,
        length: 64,
    };

    let encoded = item.encode();
    let decoded = ItemId::decode(&encoded);

    assert_eq!(decoded, item);
    assert!(decoded.is_normal());
    assert!(decoded.has_storage());
    assert_eq!(decoded.end(), Some(8192));
}

#[test]
fn item_id_unused_round_trip() {
    let item = ItemId::unused();

    let decoded = ItemId::decode(&item.encode());

    assert_eq!(decoded, item);
    assert!(decoded.is_unused());
    assert!(!decoded.has_storage());
    assert_eq!(decoded.encode(), [0u8; ITEM_ID_SIZE]);
}

#[test]
fn item_id_flags_round_trip() {
    for flags in [
        ItemIdFlags::Unused,
        ItemIdFlags::Normal,
        ItemIdFlags::Redirect,
        ItemIdFlags::Dead,
    ] {
        let item = ItemId {
            offset: 120,
            flags,
            length: 32,
        };
        assert_eq!(ItemId::decode(&item.encode()), item);
    }
}

#[test]
fn max_align_rounds_up_to_8_bytes() {
    assert_eq!(max_align(0), 0);
    assert_eq!(max_align(1), 8);
    assert_eq!(max_align(5), 8);
    assert_eq!(max_align(8), 8);
    assert_eq!(max_align(9), 16);
}
