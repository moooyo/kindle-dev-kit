//! Zero-dependency, $O(1)$ byte- and entry-budgeted LRU cache.
//!
//! Tracks retained byte weights alongside an optional entry cap, returns evicted
//! `(K, V)` pairs so callers can recycle backing buffers, supports non-promoting
//! [`WeightedLru::peek`], and lets callers choose [`OversizePolicy`] when an
//! inserted item exceeds the total byte budget.

use std::collections::HashMap;
use std::hash::Hash;

/// How [`WeightedLru::insert`] handles an entry whose `weight_bytes` exceeds
/// the cache's `max_bytes` (or when `max_entries == Some(0)`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OversizePolicy {
    /// Leave any existing entry for the same key untouched.
    KeepExisting,
    /// Remove any stale existing entry for the same key and return it in
    /// `InsertOutcome::replaced`.
    RemoveExisting,
}

/// Outcome returned by [`WeightedLru::insert`].
#[derive(Debug, Eq, PartialEq)]
pub struct InsertOutcome<K, V> {
    /// `true` if the new entry is now stored in the cache.
    pub inserted: bool,
    /// Previous value removed for the same key (either overwritten or removed
    /// under [`OversizePolicy::RemoveExisting`]).
    pub replaced: Option<V>,
    /// Least-recently-used entries evicted to satisfy byte/entry budgets, in
    /// eviction order (oldest first).
    pub evicted: Vec<(K, V)>,
}

struct Node<K, V> {
    key: K,
    value: V,
    weight: usize,
    prev: Option<usize>,
    next: Option<usize>,
}

/// Pure-`std` $O(1)$ byte-budgeted LRU cache.
pub struct WeightedLru<K, V> {
    max_bytes: usize,
    max_entries: Option<usize>,
    total_bytes: usize,
    nodes: Vec<Option<Node<K, V>>>,
    free_slots: Vec<usize>,
    index: HashMap<K, usize>,
    head: Option<usize>, // Most recently used
    tail: Option<usize>, // Least recently used
}

impl<K, V> WeightedLru<K, V>
where
    K: Eq + Hash + Clone,
{
    pub fn new(max_bytes: usize, max_entries: Option<usize>) -> Self {
        Self {
            max_bytes,
            max_entries,
            total_bytes: 0,
            nodes: Vec::new(),
            free_slots: Vec::new(),
            index: HashMap::new(),
            head: None,
            tail: None,
        }
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Iterate cached entries from most-recently-used to least-recently-used.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        let mut cursor = self.head;
        std::iter::from_fn(move || {
            let idx = cursor?;
            let node = self.nodes.get(idx)?.as_ref()?;
            cursor = node.next;
            Some((&node.key, &node.value))
        })
    }

    pub const fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub const fn max_entries(&self) -> Option<usize> {
        self.max_entries
    }

    /// Look up a value without changing its recency order.
    pub fn peek(&self, key: &K) -> Option<&V> {
        let &slot = self.index.get(key)?;
        self.nodes[slot].as_ref().map(|n| &n.value)
    }

    /// Look up a value and promote it to most-recently-used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let &slot = self.index.get(key)?;
        self.move_to_front(slot);
        self.nodes[slot].as_ref().map(|n| &n.value)
    }

    /// Look up a mutable value and promote it to most-recently-used.
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        let &slot = self.index.get(key)?;
        self.move_to_front(slot);
        self.nodes[slot].as_mut().map(|n| &mut n.value)
    }

    /// Remove a key, returning `(value, weight_bytes)` if present.
    pub fn remove(&mut self, key: &K) -> Option<(V, usize)> {
        let slot = self.index.remove(key)?;
        self.unlink(slot);
        let node = self.nodes[slot].take()?;
        self.free_slots.push(slot);
        self.total_bytes = self.total_bytes.saturating_sub(node.weight);
        Some((node.value, node.weight))
    }

    /// Clear all entries and return them in least-to-most-recent order.
    pub fn drain_all(&mut self) -> Vec<(K, V)> {
        let mut drained = Vec::with_capacity(self.index.len());
        while let Some(pair) = self.pop_lru() {
            drained.push(pair);
        }
        drained
    }

    pub fn clear(&mut self) {
        self.total_bytes = 0;
        self.nodes.clear();
        self.free_slots.clear();
        self.index.clear();
        self.head = None;
        self.tail = None;
    }

    /// Insert or replace `key` with `value` and `weight_bytes`, evicting oldest
    /// entries until both byte and entry budgets are satisfied.
    pub fn insert(
        &mut self,
        key: K,
        value: V,
        weight_bytes: usize,
        oversize: OversizePolicy,
    ) -> InsertOutcome<K, V> {
        let fits_budget = weight_bytes <= self.max_bytes && self.max_entries != Some(0);
        if !fits_budget {
            let replaced = match oversize {
                OversizePolicy::KeepExisting => None,
                OversizePolicy::RemoveExisting => self.remove(&key).map(|(v, _)| v),
            };
            return InsertOutcome {
                inserted: false,
                replaced,
                evicted: Vec::new(),
            };
        }

        let replaced = self.remove(&key).map(|(v, _)| v);

        let mut evicted = Vec::new();
        while self.total_bytes.saturating_add(weight_bytes) > self.max_bytes
            || self
                .max_entries
                .is_some_and(|cap| self.index.len() >= cap)
        {
            match self.pop_lru() {
                Some(pair) => evicted.push(pair),
                None => break,
            }
        }

        let slot = self.alloc_slot(Node {
            key: key.clone(),
            value,
            weight: weight_bytes,
            prev: None,
            next: None,
        });
        self.index.insert(key, slot);
        self.push_front(slot);
        self.total_bytes = self.total_bytes.saturating_add(weight_bytes);

        InsertOutcome {
            inserted: true,
            replaced,
            evicted,
        }
    }

    fn alloc_slot(&mut self, node: Node<K, V>) -> usize {
        if let Some(slot) = self.free_slots.pop() {
            self.nodes[slot] = Some(node);
            slot
        } else {
            let slot = self.nodes.len();
            self.nodes.push(Some(node));
            slot
        }
    }

    fn push_front(&mut self, slot: usize) {
        let old_head = self.head;
        if let Some(node) = self.nodes[slot].as_mut() {
            node.prev = None;
            node.next = old_head;
        }
        if let Some(h) = old_head {
            if let Some(hn) = self.nodes[h].as_mut() {
                hn.prev = Some(slot);
            }
        } else {
            self.tail = Some(slot);
        }
        self.head = Some(slot);
    }

    fn unlink(&mut self, slot: usize) {
        let (prev, next) = match self.nodes[slot].as_ref() {
            Some(node) => (node.prev, node.next),
            None => return,
        };
        if let Some(p) = prev {
            if let Some(pn) = self.nodes[p].as_mut() {
                pn.next = next;
            }
        } else {
            self.head = next;
        }
        if let Some(n) = next {
            if let Some(nn) = self.nodes[n].as_mut() {
                nn.prev = prev;
            }
        } else {
            self.tail = prev;
        }
        if let Some(node) = self.nodes[slot].as_mut() {
            node.prev = None;
            node.next = None;
        }
    }

    fn move_to_front(&mut self, slot: usize) {
        if self.head == Some(slot) {
            return;
        }
        self.unlink(slot);
        self.push_front(slot);
    }

    fn pop_lru(&mut self) -> Option<(K, V)> {
        let slot = self.tail?;
        self.unlink(slot);
        let node = self.nodes[slot].take()?;
        self.index.remove(&node.key);
        self.free_slots.push(slot);
        self.total_bytes = self.total_bytes.saturating_sub(node.weight);
        Some((node.key, node.value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_byte_and_entry_budgets_and_recency() {
        let mut lru = WeightedLru::new(100, Some(3));
        assert!(lru.insert("a", vec![1u8; 40], 40, OversizePolicy::KeepExisting).inserted);
        assert!(lru.insert("b", vec![2u8; 40], 40, OversizePolicy::KeepExisting).inserted);
        assert_eq!(lru.total_bytes(), 80);

        // `peek` does not promote "a"; `get` promotes "a" over "b".
        assert_eq!(lru.peek(&"a").map(Vec::len), Some(40));
        assert_eq!(lru.get(&"a").map(Vec::len), Some(40));

        let out = lru.insert("c", vec![3u8; 50], 50, OversizePolicy::KeepExisting);
        assert!(out.inserted);
        assert_eq!(out.evicted.len(), 1);
        assert_eq!(out.evicted[0].0, "b");
        assert_eq!(lru.total_bytes(), 90);
        assert!(lru.peek(&"a").is_some());
        assert!(lru.peek(&"c").is_some());

        // Entry cap (3) evicts oldest even when bytes still fit.
        let mut cap = WeightedLru::new(1000, Some(2));
        cap.insert(1, "one", 10, OversizePolicy::KeepExisting);
        cap.insert(2, "two", 10, OversizePolicy::KeepExisting);
        let res = cap.insert(3, "three", 10, OversizePolicy::KeepExisting);
        assert_eq!(res.evicted, vec![(1, "one")]);
        assert_eq!(cap.len(), 2);
    }

    #[test]
    fn oversize_policies_match_keep_and_remove_semantics() {
        let mut lru = WeightedLru::new(50, None);
        lru.insert("k", "old", 30, OversizePolicy::KeepExisting);

        let keep = lru.insert("k", "huge", 60, OversizePolicy::KeepExisting);
        assert!(!keep.inserted);
        assert_eq!(keep.replaced, None);
        assert_eq!(lru.peek(&"k"), Some(&"old"));

        let remove = lru.insert("k", "huge", 60, OversizePolicy::RemoveExisting);
        assert!(!remove.inserted);
        assert_eq!(remove.replaced, Some("old"));
        assert!(lru.is_empty());
        assert_eq!(lru.total_bytes(), 0);
    }
}
