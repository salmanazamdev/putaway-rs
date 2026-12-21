//! Exact duplicate detection.
//!
//! Comparison is byte-for-byte and streaming, so large files are not loaded
//! into memory. Putaway never deletes duplicates automatically.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Returns whether two regular files have exactly the same bytes.
///
/// # Errors
///
/// Returns an I/O error when either file cannot be opened or read.
pub fn files_are_exact_duplicates(left: &Path, right: &Path) -> io::Result<bool> {
    let mut left_file = File::open(left)?;
    let mut right_file = File::open(right)?;
    if left_file.metadata()?.len() != right_file.metadata()?.len() {
        return Ok(false);
    }

    let mut left_buffer = vec![0_u8; 64 * 1024];
    let mut right_buffer = vec![0_u8; 64 * 1024];
    loop {
        let left_read = read_fully(&mut left_file, &mut left_buffer)?;
        let right_read = read_fully(&mut right_file, &mut right_buffer)?;
        if left_read != right_read || left_buffer[..left_read] != right_buffer[..right_read] {
            return Ok(false);
        }
        if left_read == 0 {
            return Ok(true);
        }
    }
}

fn read_fully(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buffer.len() {
        let read = file.read(&mut buffer[total..])?;
        if read == 0 {
            break;
        }
        total += read;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::files_are_exact_duplicates;

    #[test]
    fn compares_exact_bytes() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time should be after the Unix epoch")
            .as_nanos();
        let root: PathBuf = std::env::temp_dir().join(format!(
            "putaway-duplicates-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("test folder should be created");
        let first = root.join("first.bin");
        let second = root.join("second.bin");
        let third = root.join("third.bin");
        fs::write(&first, b"same bytes").expect("first file should be written");
        fs::write(&second, b"same bytes").expect("second file should be written");
        fs::write(&third, b"different!").expect("third file should be written");

        assert!(files_are_exact_duplicates(&first, &second).expect("comparison should work"));
        assert!(!files_are_exact_duplicates(&first, &third).expect("comparison should work"));

        let _ = fs::remove_dir_all(root);
    }
}
