pub(crate) mod project_vocab;
mod protocol;
pub(crate) mod tools;

#[cfg(test)]
mod tests;

use std::error::Error;
use std::io::{self, Write};

/// The only protocol writer used by the MCP server. Every frame is serialized
/// as one line and flushed immediately; diagnostics never use this writer.
pub(crate) fn write_line<W: Write>(writer: &mut W, value: &serde_json::Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()
}

pub(crate) async fn run(context: tauri::Context<tauri::Wry>) -> Result<(), Box<dyn Error>> {
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let stdout = std::io::stdout();
    let mut writer = stdout.lock();
    let mut executor = tools::ProductionExecutor::new(context);
    protocol::serve(&mut reader, &mut writer, &mut executor).await?;
    Ok(())
}
