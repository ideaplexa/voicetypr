pub(crate) mod diagnose;
pub(crate) mod install;
pub(crate) mod last_take;
pub(crate) mod vocabulary;

#[cfg(test)]
mod tests;

use std::{
    fs::{File, Metadata, OpenOptions},
    io,
    path::Path,
};

fn open_regular_read(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(io::Error::other("Expected a regular file"));
    }
    Ok(file)
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.is_symlink() || (metadata.is_file() && metadata.nlink() != 1)
    }
}
