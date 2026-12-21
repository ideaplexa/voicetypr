use super::patch::StoreChange;
use serde_json::Value;
#[cfg(test)]
use tauri_plugin_store::Store;

pub(super) fn push(changes: &mut Vec<StoreChange>, key: &'static str, value: Option<Value>) {
    if let Some((_, existing)) = changes
        .iter_mut()
        .find(|(existing_key, _)| *existing_key == key)
    {
        *existing = value;
    } else {
        changes.push((key, value));
    }
}

pub(super) fn set(changes: &mut Vec<StoreChange>, key: &'static str, value: impl Into<Value>) {
    push(changes, key, Some(value.into()));
}

pub(super) fn delete(changes: &mut Vec<StoreChange>, key: &'static str) {
    push(changes, key, None);
}

#[cfg(test)]
pub(crate) fn apply_store_changes<R: tauri::Runtime>(
    store: &Store<R>,
    changes: impl IntoIterator<Item = StoreChange>,
) {
    for (key, value) in changes {
        match value {
            Some(value) => store.set(key, value),
            None => {
                store.delete(key);
            }
        }
    }
}
