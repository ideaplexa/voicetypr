use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::LazyLock;

#[derive(Clone, Default)]
pub struct Trace {
    pub generation: u64,
    pub id: String,
    pub properties: Vec<(&'static str, Value)>,
}
impl Trace {
    pub(crate) fn consent_epoch(&self) -> Option<u64> {
        self.properties
            .iter()
            .find(|(key, _)| *key == "_take_epoch")
            .and_then(|(_, value)| value.as_u64())
    }
}
#[derive(Default)]
struct TraceRegistry {
    ring: VecDeque<Trace>,
    outstanding: HashMap<u64, (Trace, usize)>,
}
impl TraceRegistry {
    fn get(&self, generation: u64) -> Option<Trace> {
        self.outstanding
            .get(&generation)
            .map(|(trace, _)| trace.clone())
            .or_else(|| {
                self.ring
                    .iter()
                    .find(|t| t.generation == generation)
                    .cloned()
            })
    }
    fn pin(&mut self, generation: u64) -> bool {
        let Some(trace) = self.get(generation) else {
            return false;
        };
        self.outstanding.entry(generation).or_insert((trace, 0)).1 += 1;
        true
    }
    fn release(&mut self, generation: u64) {
        if let Some((_, count)) = self.outstanding.get_mut(&generation) {
            *count -= 1;
            if *count == 0 {
                self.outstanding.remove(&generation);
            }
        }
    }
}
static TRACES: LazyLock<Mutex<TraceRegistry>> =
    LazyLock::new(|| Mutex::new(TraceRegistry::default()));
/// Pins only outstanding work, independently of the five-entry support ring.
pub struct TraceLease(u64);
impl Drop for TraceLease {
    fn drop(&mut self) {
        TRACES.lock().release(self.0);
    }
}
pub fn pin(generation: u64) -> Option<TraceLease> {
    let pinned = TRACES.lock().pin(generation);
    if pinned {
        Some(TraceLease(generation))
    } else {
        None
    }
}
pub fn begin(generation: u64) {
    let epoch = crate::product_analytics::consent_epoch();
    push_trace(
        &mut TRACES.lock().ring,
        Trace {
            generation,
            id: uuid::Uuid::new_v4().to_string(),
            properties: epoch
                .map(|value| ("_take_epoch", Value::from(value)))
                .into_iter()
                .collect(),
        },
    );
}
pub(crate) fn take_epoch(generation: u64) -> Option<u64> {
    properties(generation)
        .into_iter()
        .find(|(key, _)| *key == "_take_epoch")
        .and_then(|(_, value)| value.as_u64())
        .filter(|epoch| Some(*epoch) == crate::product_analytics::consent_epoch())
}
pub(crate) fn claim_completion(generation: u64) -> bool {
    let mut traces = TRACES.lock();
    let Some(trace) = traces.get(generation) else {
        return false;
    };
    if trace.properties.iter().any(|(key, _)| *key == "_settled") {
        return false;
    }
    if let Some((t, _)) = traces.outstanding.get_mut(&generation) {
        t.properties.push(("_settled", true.into()));
    }
    if let Some(t) = traces.ring.iter_mut().find(|t| t.generation == generation) {
        t.properties.push(("_settled", true.into()));
    }
    true
}
fn push_trace(traces: &mut VecDeque<Trace>, trace: Trace) {
    traces.push_back(trace);
    while traces.len() > 5 {
        traces.pop_front();
    }
}
pub fn snapshot(generation: u64) -> Option<Trace> {
    TRACES.lock().get(generation)
}
pub fn trace_id(generation: u64) -> Option<String> {
    snapshot(generation).map(|t| t.id)
}
pub fn last_ids() -> Vec<String> {
    TRACES.lock().ring.iter().map(|t| t.id.clone()).collect()
}
pub fn update(generation: u64, key: &'static str, value: Value) {
    let mut traces = TRACES.lock();
    let update = |t: &mut Trace| {
        if key == "failure_reason" && t.properties.iter().any(|(k, v)| *k == key && v != "none") {
            return;
        }
        t.properties.retain(|(k, _)| *k != key);
        t.properties.push((key, value.clone()));
    };
    if let Some((t, _)) = traces.outstanding.get_mut(&generation) {
        update(t);
    }
    if let Some(t) = traces.ring.iter_mut().find(|t| t.generation == generation) {
        update(t);
    }
}
pub fn properties(generation: u64) -> Vec<(&'static str, Value)> {
    snapshot(generation)
        .map(|t| t.properties)
        .unwrap_or_default()
}
pub fn inherit(from: u64, to: u64, fallback: Option<Trace>) {
    let mut traces = TRACES.lock();
    let original = traces.get(from).or(fallback);
    inherit_trace(&mut traces.ring, from, to, original);
}
fn inherit_trace(traces: &mut VecDeque<Trace>, from: u64, to: u64, fallback: Option<Trace>) {
    let original = traces
        .iter()
        .find(|t| t.generation == from)
        .cloned()
        .or(fallback);
    if let Some(mut trace) = original {
        // A retry is an alias; original completions must still find their UUID.
        traces.retain(|t| t.generation != to);
        trace.generation = to;
        push_trace(traces, trace);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outstanding_trace_survives_ring_eviction_and_retry_alias() {
        let mut registry = TraceRegistry::default();
        let original = Trace {
            generation: 1,
            id: uuid::Uuid::new_v4().to_string(),
            properties: vec![],
        };
        push_trace(&mut registry.ring, original.clone());
        assert!(registry.pin(1));
        let fallback = registry.get(1);
        inherit_trace(&mut registry.ring, 1, 2, fallback);
        assert!(registry.pin(2));
        assert_eq!(registry.get(1).unwrap().id, original.id);
        for generation in 3..12 {
            push_trace(
                &mut registry.ring,
                Trace {
                    generation,
                    id: uuid::Uuid::new_v4().to_string(),
                    properties: vec![],
                },
            );
        }
        assert_eq!(registry.ring.len(), 5);
        assert_eq!(registry.get(1).unwrap().id, original.id);
        assert_eq!(registry.get(2).unwrap().id, original.id);
        registry.release(2);
        assert!(registry.get(2).is_none());
        assert_eq!(registry.get(1).unwrap().id, original.id);
        registry.release(1);
        assert!(registry.outstanding.is_empty());
    }

    #[test]
    fn trace_is_random_and_threads_by_generation() {
        let mut traces = VecDeque::new();
        let original = Trace {
            generation: 901,
            id: uuid::Uuid::new_v4().to_string(),
            properties: vec![],
        };
        push_trace(&mut traces, original.clone());
        assert_eq!(
            uuid::Uuid::parse_str(&original.id)
                .unwrap()
                .get_version_num(),
            4
        );
        inherit_trace(&mut traces, 901, 902, None);
        assert_eq!(traces[0].id, original.id);
        assert!(traces.iter().any(|trace| trace.generation == 901));
        for generation in 903..910 {
            push_trace(
                &mut traces,
                Trace {
                    generation,
                    id: uuid::Uuid::new_v4().to_string(),
                    properties: vec![],
                },
            );
        }
        assert_eq!(traces.len(), 5);
        // A kept clip retains its content-free snapshot after the report ring rolls.
        inherit_trace(&mut traces, 902, 910, Some(original.clone()));
        assert_eq!(traces.back().unwrap().id, original.id);
        assert_eq!(traces.back().unwrap().generation, 910);
    }
}
