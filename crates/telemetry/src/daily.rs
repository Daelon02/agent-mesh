use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::PathBuf,
};
use time::{Date, OffsetDateTime};

/// Runs on the appender worker. Only archives are dated, so the UI always
/// opens a regular file at the same path, even on Windows without symlink rights.
pub(super) struct DailyFile {
    path: PathBuf,
    file: File,
    day: Date,
}

impl DailyFile {
    pub(super) fn open(path: PathBuf) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let day = OffsetDateTime::from(file.metadata()?.modified()?).date();
        let mut writer = Self { path, file, day };
        writer.rotate_to(OffsetDateTime::now_utc().date())?;
        Ok(writer)
    }

    fn rotate_to(&mut self, today: Date) -> io::Result<()> {
        if self.day == today {
            return Ok(());
        }
        // If reopening failed after a successful rename, the next event
        // retries creation without trying to archive the missing path again.
        if self.path.try_exists()? && self.file.metadata()?.len() > 0 {
            self.file.flush()?;
            let mut archive = self.path.with_extension(format!("log.{}", self.day));
            // A clock adjustment can revisit an already archived day.
            let mut suffix = 1_u64;
            while archive.try_exists()? {
                archive = self
                    .path
                    .with_extension(format!("log.{}.{suffix}", self.day));
                suffix += 1;
            }
            fs::rename(&self.path, &archive)?;
        }
        self.file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.day = today;
        Ok(())
    }
}

impl Write for DailyFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.rotate_to(OffsetDateTime::now_utc().date())?;
        self.file.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn rotates_across_restart_and_while_running() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("info.log");
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(86_400);
        fs::write(&path, "first")?;
        File::options().write(true).open(&path)?.set_modified(old)?;

        let mut log = DailyFile::open(path)?;
        assert_eq!(
            fs::read_to_string(dir.path().join("info.log.1970-01-02"))?,
            "first"
        );
        log.write_all(b"second")?;
        let archive = dir.path().join(format!("info.log.{}", log.day));
        log.rotate_to(OffsetDateTime::UNIX_EPOCH.date())?;
        assert_eq!(fs::read_to_string(archive)?, "second");
        assert_eq!(fs::read_to_string(&log.path)?, "");
        Ok(())
    }

    #[test]
    fn rollover_recovers_if_active_path_is_already_archived() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut log = DailyFile::open(dir.path().join("error.log"))?;
        log.write_all(b"before")?;
        let archive = dir.path().join("error.log.previous");
        fs::rename(&log.path, &archive)?;
        log.rotate_to(OffsetDateTime::UNIX_EPOCH.date())?;
        log.write_all(b"after")?;
        assert_eq!(fs::read_to_string(archive)?, "before");
        assert_eq!(fs::read_to_string(&log.path)?, "after");
        Ok(())
    }
}
