use std::collections::{HashMap, HashSet};
use storage_core::tuple::{FIRST_NORMAL_TRANSACTION_ID, INVALID_TRANSACTION_ID};
use storage_core::{
    HEAP_XMAX_COMMITTED, HEAP_XMAX_INVALID, HEAP_XMIN_COMMITTED, HEAP_XMIN_INVALID, HeapTupleHeader,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxStatus {
    InProgress,
    Committed,
    Aborted,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub xmin: u32,
    pub xmax: u32,
    pub active_xids: HashSet<u32>,
    pub current_xid: u32,
}

impl Snapshot {
    pub fn is_xid_visible(&self, xid: u32, tx_mgr: &TransactionManager) -> bool {
        if xid == INVALID_TRANSACTION_ID {
            return false;
        }
        if xid == self.current_xid {
            return true;
        }
        if xid >= self.xmax || self.active_xids.contains(&xid) {
            return false;
        }
        tx_mgr.status(xid) == TxStatus::Committed
    }
}

pub struct TransactionManager {
    next_xid: u32,
    active: HashSet<u32>,
    // commit logs
    clog: HashMap<u32, TxStatus>,
}

impl TransactionManager {
    pub fn new() -> Self {
        Self {
            next_xid: FIRST_NORMAL_TRANSACTION_ID,
            active: HashSet::new(),
            clog: HashMap::new(),
        }
    }

    pub fn restore_xid_state(
        &mut self,
        committed: impl IntoIterator<Item = u32>,
        aborted: impl IntoIterator<Item = u32>,
    ) {
        for xid in committed {
            self.clog.insert(xid, TxStatus::Committed);
            self.next_xid = self.next_xid.max(xid + 1);
        }
        for xid in aborted {
            self.clog.insert(xid, TxStatus::Aborted);
            self.next_xid = self.next_xid.max(xid + 1);
        }
    }

    pub fn begin(&mut self) -> u32 {
        let xid = self.next_xid;
        self.next_xid += 1;
        self.active.insert(xid);
        self.clog.insert(xid, TxStatus::InProgress);
        xid
    }

    pub fn commit(&mut self, xid: u32) {
        self.active.remove(&xid);
        self.clog.insert(xid, TxStatus::Committed);
    }

    pub fn abort(&mut self, xid: u32) {
        self.active.remove(&xid);
        self.clog.insert(xid, TxStatus::Aborted);
    }

    pub fn status(&self, xid: u32) -> TxStatus {
        self.clog.get(&xid).copied().unwrap_or(TxStatus::Aborted)
    }

    pub fn snapshot(&self, current_xid: u32) -> Snapshot {
        let xmin = self.active.iter().copied().min().unwrap_or(self.next_xid);
        Snapshot {
            xmin,
            xmax: self.next_xid,
            active_xids: self.active.clone(),
            current_xid,
        }
    }

    /// Evaluates PostgreSQL `HeapTupleSatisfiesMVCC` visibility rules.
    pub fn is_tuple_visible(&self, header: &HeapTupleHeader, snapshot: &Snapshot) -> bool {
        // 1. Check xmin
        if (header.t_infomask & HEAP_XMIN_INVALID) != 0 {
            return false;
        }
        let xmin_committed = (header.t_infomask & HEAP_XMIN_COMMITTED) != 0;
        let xmin_visible = if xmin_committed {
            header.t_xmin < snapshot.xmax && !snapshot.active_xids.contains(&header.t_xmin)
        } else {
            snapshot.is_xid_visible(header.t_xmin, self)
        };
        if !xmin_visible {
            return false;
        }

        // 2. Check xmax
        if (header.t_infomask & HEAP_XMAX_INVALID) != 0 || header.t_xmax == INVALID_TRANSACTION_ID {
            return true;
        }
        let xmax_committed = (header.t_infomask & HEAP_XMAX_COMMITTED) != 0;
        let xmax_visible = if xmax_committed {
            header.t_xmax < snapshot.xmax && !snapshot.active_xids.contains(&header.t_xmax)
        } else {
            snapshot.is_xid_visible(header.t_xmax, self)
        };

        !xmax_visible
    }
}

impl Default for TransactionManager {
    fn default() -> Self {
        Self::new()
    }
}
