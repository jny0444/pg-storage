use storage_core::{
    BLOCK_SIZE, PageError, SlottedPage,
    page::{ITEM_ID_SIZE, MAXALIGN, PAGE_HEADER_SIZE, max_align},
};

#[test]
fn initialize_empty_page() {
    let page = SlottedPage::new();

    assert_eq!(page.lower() as usize, PAGE_HEADER_SIZE);
    assert_eq!(page.upper() as usize, BLOCK_SIZE);
    assert_eq!(page.slot_count(), 0);
    assert!(page.validate().is_ok());
}

#[test]
fn initial_page_has_full_free_space() {
    let page = SlottedPage::new();

    assert_eq!(page.free_space().unwrap(), BLOCK_SIZE - PAGE_HEADER_SIZE);
}

#[test]
fn insert_single_tuple() {
    let mut page = SlottedPage::new();

    let slot = page.insert_tuple(b"hello").unwrap();

    assert_eq!(slot, 1);
    assert_eq!(page.slot_count(), 1);
}

#[test]
fn retrieve_inserted_tuple() {
    let mut page = SlottedPage::new();

    let slot = page.insert_tuple(b"hello world").unwrap();

    let tuple = page.get_tuple(slot).unwrap();

    assert_eq!(tuple, b"hello world");
}

#[test]
fn insert_multiple_tuples() {
    let mut page = SlottedPage::new();

    let first = page.insert_tuple(b"first").unwrap();
    let second = page.insert_tuple(b"second").unwrap();
    let third = page.insert_tuple(b"third").unwrap();

    assert_eq!(first, 1);
    assert_eq!(second, 2);
    assert_eq!(third, 3);

    assert_eq!(page.get_tuple(first).unwrap(), b"first");
    assert_eq!(page.get_tuple(second).unwrap(), b"second");
    assert_eq!(page.get_tuple(third).unwrap(), b"third");
}

#[test]
fn free_space_decreases_after_insertion() {
    let mut page = SlottedPage::new();

    let initial = page.free_space().unwrap();

    page.insert_tuple(b"hello").unwrap();

    assert_eq!(
        page.free_space().unwrap(),
        initial - max_align(5) - ITEM_ID_SIZE
    );
}

#[test]
fn tuples_are_stored_backwards() {
    let mut page = SlottedPage::new();

    page.insert_tuple(b"first").unwrap();

    let first_upper = page.upper();

    page.insert_tuple(b"second").unwrap();

    let second_upper = page.upper();

    assert!(second_upper < first_upper);
}

#[test]
fn reject_empty_tuple() {
    let mut page = SlottedPage::new();

    assert_eq!(page.insert_tuple(b""), Err(PageError::EmptyTuple));
}

#[test]
fn reject_invalid_slot_zero() {
    let page = SlottedPage::new();

    assert_eq!(page.get_tuple(0), Err(PageError::InvalidSlot));
}

#[test]
fn reject_nonexistent_slot() {
    let mut page = SlottedPage::new();

    page.insert_tuple(b"hello").unwrap();

    assert_eq!(page.get_tuple(2), Err(PageError::InvalidSlot));
}

#[test]
fn page_remains_valid_after_multiple_insertions() {
    let mut page = SlottedPage::new();

    for i in 0..100 {
        let tuple = format!("tuple-{i}");
        page.insert_tuple(tuple.as_bytes()).unwrap();

        assert!(page.validate().is_ok());
    }
}

#[test]
fn reject_tuple_when_page_is_full() {
    let mut page = SlottedPage::new();

    let tuple = vec![42u8; 4096];

    page.insert_tuple(&tuple).unwrap();

    let result = page.insert_tuple(&tuple);

    assert_eq!(result, Err(PageError::PageFull));
}

#[test]
fn reject_corrupted_page_header() {
    let page = SlottedPage::new();
    let mut block = page.block().clone();

    block.as_bytes_mut()[18] = 0xFF;

    assert_eq!(
        SlottedPage::from_block(block).err(),
        Some(PageError::InvalidHeader)
    );
}

#[test]
fn delete_existing_tuple() {
    let mut page = SlottedPage::new();

    let slot = page.insert_tuple(b"hello").unwrap();

    assert!(page.delete_tuple(slot).is_ok());
}

#[test]
fn deleted_tuple_cannot_be_retrieved() {
    let mut page = SlottedPage::new();

    let slot = page.insert_tuple(b"hello").unwrap();

    page.delete_tuple(slot).unwrap();

    assert_eq!(page.get_tuple(slot), Err(PageError::InvalidSlot));
}

#[test]
fn deleting_tuple_preserves_other_tuples() {
    let mut page = SlottedPage::new();

    let first = page.insert_tuple(b"first").unwrap();
    let second = page.insert_tuple(b"second").unwrap();
    let third = page.insert_tuple(b"third").unwrap();

    page.delete_tuple(second).unwrap();

    assert_eq!(page.get_tuple(first).unwrap(), b"first");
    assert_eq!(page.get_tuple(third).unwrap(), b"third");
}

#[test]
fn deletion_preserves_slot_count() {
    let mut page = SlottedPage::new();

    let first = page.insert_tuple(b"first").unwrap();
    page.insert_tuple(b"second").unwrap();

    page.delete_tuple(first).unwrap();

    assert_eq!(page.slot_count(), 2);
}

#[test]
fn deletion_does_not_change_free_space() {
    let mut page = SlottedPage::new();

    let slot = page.insert_tuple(b"hello").unwrap();

    let before = page.free_space().unwrap();

    page.delete_tuple(slot).unwrap();

    let after = page.free_space().unwrap();

    assert_eq!(before, after);
}

#[test]
fn reject_deletion_of_nonexistent_slot() {
    let mut page = SlottedPage::new();

    assert_eq!(page.delete_tuple(1), Err(PageError::InvalidSlot));
}

#[test]
fn reject_deletion_of_slot_zero() {
    let mut page = SlottedPage::new();

    assert_eq!(page.delete_tuple(0), Err(PageError::InvalidSlot));
}

#[test]
fn reject_double_deletion() {
    let mut page = SlottedPage::new();

    let slot = page.insert_tuple(b"hello").unwrap();

    page.delete_tuple(slot).unwrap();

    assert_eq!(page.delete_tuple(slot), Err(PageError::SlotAlreadyDeleted));
}

#[test]
fn page_remains_valid_after_deletion() {
    let mut page = SlottedPage::new();

    let first = page.insert_tuple(b"first").unwrap();
    let second = page.insert_tuple(b"second").unwrap();

    page.delete_tuple(first).unwrap();
    page.delete_tuple(second).unwrap();

    assert!(page.validate().is_ok());
}

#[test]
fn compact_without_deleted_tuples_preserves_data() {
    let mut page = SlottedPage::new();

    let slot_a = page.insert_tuple(b"tuple A").unwrap();
    let slot_b = page.insert_tuple(b"tuple B").unwrap();
    let slot_c = page.insert_tuple(b"tuple C").unwrap();

    let free_before = page.free_space().unwrap();

    page.compact().unwrap();

    assert_eq!(page.get_tuple(slot_a).unwrap(), b"tuple A");
    assert_eq!(page.get_tuple(slot_b).unwrap(), b"tuple B");
    assert_eq!(page.get_tuple(slot_c).unwrap(), b"tuple C");

    assert_eq!(page.free_space().unwrap(), free_before);
    assert!(page.validate().is_ok());
}

#[test]
fn compact_after_deleting_one_tuple_reclaims_space() {
    let mut page = SlottedPage::new();

    let slot_a = page.insert_tuple(b"tuple A").unwrap();
    let slot_b = page.insert_tuple(b"tuple B").unwrap();
    let slot_c = page.insert_tuple(b"tuple C").unwrap();

    page.delete_tuple(slot_b).unwrap();

    let free_before = page.free_space().unwrap();

    page.compact().unwrap();

    let free_after = page.free_space().unwrap();

    assert_eq!(page.get_tuple(slot_a).unwrap(), b"tuple A");
    assert_eq!(page.get_tuple(slot_c).unwrap(), b"tuple C");

    assert_eq!(free_after, free_before + max_align(b"tuple B".len()));

    assert!(page.validate().is_ok());
}

#[test]
fn compact_after_deleting_multiple_tuples_reclaims_space() {
    let mut page = SlottedPage::new();

    let slot_a = page.insert_tuple(b"tuple A").unwrap();
    let slot_b = page.insert_tuple(b"tuple B").unwrap();
    let slot_c = page.insert_tuple(b"tuple C").unwrap();
    let slot_d = page.insert_tuple(b"tuple D").unwrap();

    page.delete_tuple(slot_b).unwrap();
    page.delete_tuple(slot_d).unwrap();

    let free_before = page.free_space().unwrap();

    page.compact().unwrap();

    let free_after = page.free_space().unwrap();

    assert_eq!(page.get_tuple(slot_a).unwrap(), b"tuple A");
    assert_eq!(page.get_tuple(slot_c).unwrap(), b"tuple C");

    assert_eq!(
        free_after,
        free_before + max_align(b"tuple B".len()) + max_align(b"tuple D".len())
    );

    assert!(page.validate().is_ok());
}

#[test]
fn compact_preserves_original_slot_ids() {
    let mut page = SlottedPage::new();

    let slot_a = page.insert_tuple(b"A").unwrap();
    let slot_b = page.insert_tuple(b"B").unwrap();
    let slot_c = page.insert_tuple(b"C").unwrap();

    page.delete_tuple(slot_b).unwrap();

    page.compact().unwrap();

    assert_eq!(slot_a, 1);
    assert_eq!(slot_b, 2);
    assert_eq!(slot_c, 3);

    assert_eq!(page.get_tuple(1).unwrap(), b"A");
    assert_eq!(page.get_tuple(3).unwrap(), b"C");
}

#[test]
fn compact_keeps_deleted_slots_unused() {
    let mut page = SlottedPage::new();

    let slot_a = page.insert_tuple(b"A").unwrap();
    let slot_b = page.insert_tuple(b"B").unwrap();
    let slot_c = page.insert_tuple(b"C").unwrap();

    page.delete_tuple(slot_b).unwrap();

    page.compact().unwrap();

    assert_eq!(page.get_tuple(slot_b), Err(PageError::InvalidSlot));

    assert_eq!(page.get_tuple(slot_a).unwrap(), b"A");
    assert_eq!(page.get_tuple(slot_c).unwrap(), b"C");
}

#[test]
fn compact_twice_preserves_page_contents() {
    let mut page = SlottedPage::new();

    let slot_a = page.insert_tuple(b"tuple A").unwrap();
    let slot_b = page.insert_tuple(b"tuple B").unwrap();
    let slot_c = page.insert_tuple(b"tuple C").unwrap();

    page.delete_tuple(slot_b).unwrap();

    page.compact().unwrap();

    let free_after_first = page.free_space().unwrap();
    let tuple_a_after_first = page.get_tuple(slot_a).unwrap();
    let tuple_c_after_first = page.get_tuple(slot_c).unwrap();

    page.compact().unwrap();

    assert_eq!(page.free_space().unwrap(), free_after_first);
    assert_eq!(page.get_tuple(slot_a).unwrap(), tuple_a_after_first);
    assert_eq!(page.get_tuple(slot_c).unwrap(), tuple_c_after_first);

    assert!(page.validate().is_ok());
}

#[test]
fn compact_page_with_all_tuples_deleted() {
    let mut page = SlottedPage::new();

    let slot_a = page.insert_tuple(b"tuple A").unwrap();
    let slot_b = page.insert_tuple(b"tuple B").unwrap();

    page.delete_tuple(slot_a).unwrap();
    page.delete_tuple(slot_b).unwrap();

    let free_before = page.free_space().unwrap();

    page.compact().unwrap();

    assert_eq!(
        page.free_space().unwrap(),
        free_before + max_align(b"tuple A".len()) + max_align(b"tuple B".len())
    );

    assert_eq!(page.get_tuple(slot_a), Err(PageError::InvalidSlot));

    assert_eq!(page.get_tuple(slot_b), Err(PageError::InvalidSlot));

    assert!(page.validate().is_ok());
}

#[test]
fn new_page_initializes_postgres_header() {
    let page = SlottedPage::new();
    let header = page.header().unwrap();

    assert_eq!(header.lower, 24);
    assert_eq!(header.upper, 8192);
    assert_eq!(header.special, 8192);
    assert_eq!(header.pagesize_version, 0x2004);
}

#[test]
fn inserted_tuples_are_maxaligned() {
    let mut page = SlottedPage::new();

    page.insert_tuple(b"a").unwrap();
    assert_eq!(page.upper() as usize, BLOCK_SIZE - MAXALIGN);

    page.insert_tuple(b"123456789").unwrap();
    assert_eq!(page.upper() as usize, BLOCK_SIZE - MAXALIGN - 16);
}

#[test]
fn from_block_round_trip() {
    let mut page = SlottedPage::new();
    let slot = page.insert_tuple(b"pg-tuple").unwrap();

    let restored = SlottedPage::from_block(page.block().clone()).unwrap();

    assert_eq!(restored.get_tuple(slot).unwrap(), b"pg-tuple");
}
