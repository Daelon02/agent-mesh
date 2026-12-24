use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use core_domain::{AppError, AppResult};

use crate::{ERROR_LOG, INFO_LOG, WARNING_LOG};

/// Read the active file in chronological order. Accept a level prefix or its
/// full log name. Empty and not-yet-created logs have an empty tail.
pub fn read_log_tail(log_dir: &Path, prefix: &str, max_lines: usize) -> AppResult<Vec<String>> {
    let name = match prefix {
        "info" | INFO_LOG => INFO_LOG,
        "warning" | WARNING_LOG => WARNING_LOG,
        "error" | ERROR_LOG => ERROR_LOG,
        _ => return Err(AppError::Validation("unknown log prefix".into())),
    };
    if max_lines == 0 {
        return Ok(Vec::new());
    }
    let mut file = match File::open(log_dir.join(name)) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };

    // Bound the read to the initial length even when new events keep arriving.
    let end = file.metadata()?.len();
    let start = tail_start(&mut file, end, max_lines)?;
    file.seek(SeekFrom::Start(start))?;
    let lines = BufReader::new(file.take(end - start)).lines();
    Ok(lines.collect::<io::Result<_>>()?)
}

fn tail_start(file: &mut File, end: u64, mut remaining: usize) -> io::Result<u64> {
    const BLOCK_SIZE: usize = 8192;
    let mut block = [0; BLOCK_SIZE];
    let mut offset = end;
    while offset > 0 {
        let size = offset.min(BLOCK_SIZE as u64) as usize;
        offset -= size as u64;
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut block[..size])?;
        for (i, &byte) in block[..size].iter().enumerate().rev() {
            let after = offset + i as u64 + 1;
            if byte == b'\n' && after != end {
                remaining -= 1;
                if remaining == 0 {
                    return Ok(after);
                }
            }
        }
    }
    Ok(0)
}
