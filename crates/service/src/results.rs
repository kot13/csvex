use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use csvx_engine::ResultTable;

use crate::ServiceError;
use crate::dataset::ResultSource;

pub(crate) const MAX_RESULTS: usize = 8;
pub(crate) const MAX_TOTAL_ROWS: u64 = 20_000_000;

#[derive(Clone)]
pub(crate) struct ResultEntry {
    pub table: Arc<ResultTable>,
    pub sql: String,
    pub title: String,
    pub created_at_ms: u64,
    pub source: ResultSource,
    pub truncated: bool,
    pub pinned: usize,
}

pub(crate) struct ResultStore {
    entries: HashMap<String, ResultEntry>,
    order: VecDeque<String>,
    max_results: usize,
    max_total_rows: u64,
}

impl Default for ResultStore {
    fn default() -> Self {
        Self::new(MAX_RESULTS, MAX_TOTAL_ROWS)
    }
}

impl ResultStore {
    pub(crate) fn new(max_results: usize, max_total_rows: u64) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            max_results,
            max_total_rows,
        }
    }

    pub(crate) fn get(&mut self, id: &str) -> Option<ResultEntry> {
        let entry = self.entries.get(id)?.clone();
        self.order.retain(|candidate| candidate != id);
        self.order.push_back(id.to_string());
        Some(entry)
    }

    pub(crate) fn entries(&self) -> Vec<ResultEntry> {
        self.entries.values().cloned().collect()
    }

    pub(crate) fn insert(&mut self, entry: ResultEntry) -> Result<(), ServiceError> {
        self.make_room(entry.table.info.rows)?;
        let id = entry.table.info.name.clone();
        self.order.push_back(id.clone());
        self.entries.insert(id, entry);
        Ok(())
    }

    pub(crate) fn release(&mut self, id: &str) -> Result<(), ServiceError> {
        let Some(entry) = self.entries.get(id) else {
            return Err(ServiceError::ResultNotFound(id.to_string()));
        };
        if entry.pinned > 0 {
            return Err(ServiceError::ResultInUse);
        }
        self.remove(id);
        Ok(())
    }

    pub(crate) fn pin(&mut self, id: &str) -> bool {
        let Some(entry) = self.entries.get_mut(id) else {
            return false;
        };
        entry.pinned = entry.pinned.saturating_add(1);
        true
    }

    pub(crate) fn unpin(&mut self, id: &str) -> bool {
        let Some(entry) = self.entries.get_mut(id) else {
            return false;
        };
        entry.pinned = entry.pinned.saturating_sub(1);
        true
    }

    fn make_room(&mut self, rows: u64) -> Result<(), ServiceError> {
        if rows > self.max_total_rows {
            return Err(ServiceError::ResultStoreFull);
        }
        while self.entries.len() >= self.max_results
            || self.total_rows().saturating_add(rows) > self.max_total_rows
        {
            let Some(id) = self
                .order
                .iter()
                .find(|id| self.entries.get(*id).is_some_and(|entry| entry.pinned == 0))
                .cloned()
            else {
                return Err(ServiceError::ResultStoreFull);
            };
            self.remove(&id);
        }
        Ok(())
    }

    fn total_rows(&self) -> u64 {
        self.entries.values().fold(0u64, |total, entry| {
            total.saturating_add(entry.table.info.rows)
        })
    }

    fn remove(&mut self, id: &str) {
        self.entries.remove(id);
        self.order.retain(|candidate| candidate != id);
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or_default()
}

pub(crate) fn result_title(sql: &str) -> String {
    let one_line = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.is_empty() {
        return "SQL result".to_string();
    }
    let mut title = one_line.chars().take(80).collect::<String>();
    if one_line.chars().count() > 80 {
        title.push('…');
    }
    title
}
