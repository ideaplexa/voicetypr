pub(crate) const AUDIO_HISTORY_SOURCE: &str = concat!(
    include_str!("../commands/audio_history.rs"),
    "\n",
    include_str!("../commands/audio_history/audio.rs"),
    "\n",
    include_str!("../commands/audio_history/entries.rs"),
    "\n",
    include_str!("../commands/audio_history/files.rs"),
    "\n",
    include_str!("../commands/audio_history/retranscription.rs"),
    "\n",
    include_str!("../commands/audio_history/rows.rs"),
);
