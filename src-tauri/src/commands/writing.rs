use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DictionaryPackInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub languages: Vec<&'static str>,
    pub term_count: usize,
}

#[tauri::command]
pub fn list_dictionary_packs() -> Vec<DictionaryPackInfo> {
    transcript_text::packs::dictionary_pack_metadata()
        .into_iter()
        .map(|pack| DictionaryPackInfo {
            id: pack.id,
            name: pack.name,
            description: pack.description,
            languages: pack.languages.to_vec(),
            term_count: pack.term_count,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_command_metadata_is_read_only_catalog_data() {
        let packs = list_dictionary_packs();
        assert_eq!(packs.len(), 5);
        assert_eq!(packs[0].id, "legal-de");
        assert!(packs.iter().all(|pack| pack.term_count > 0
            && !pack.name.is_empty()
            && !pack.description.is_empty()
            && !pack.languages.is_empty()));
        assert!(packs.iter().all(|pack| pack.term_count <= 500));
    }
}
