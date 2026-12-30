//! Speed, sizes and time left of a download.

use std::time::Instant;

pub fn format_bytes(bytes: u64) -> String {
    let n = bytes as f64;
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", n / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.1} MB", n / 1_048_576.0),
        _ => format!("{:.2} GB", n / 1_073_741_824.0),
    }
}

pub fn format_speed(per_second: f64) -> String {
    if per_second < 1024.0 {
        format!("{per_second:.0} B/s")
    } else if per_second < 1_048_576.0 {
        format!("{:.1} KB/s", per_second / 1024.0)
    } else {
        format!("{:.1} MB/s", per_second / 1_048_576.0)
    }
}

/// "2m 15s", or `--` when it can't be told.
pub fn format_eta(seconds: f64) -> String {
    if !(seconds > 0.0 && seconds <= 86400.0) {
        return "--".into();
    }
    let s = seconds as u64;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, s % 3600 / 60),
    }
}

/// How far a download is, and how fast it goes.
#[derive(Clone, Debug, Default)]
pub struct Meter {
    pub done: u64,
    /// 0 while unknown.
    pub total: u64,
    pub speed: f64,
    since: Option<(Instant, u64)>,
}

impl Meter {
    pub fn update(&mut self, now: Instant, done: u64, total: u64) {
        (self.done, self.total) = (done, total);
        let Some((then, before)) = self.since else {
            self.since = Some((now, done));
            return;
        };
        let seconds = (now - then).as_secs_f64();
        if seconds >= 0.25 {
            let current = done.saturating_sub(before) as f64 / seconds;
            self.speed = if self.speed > 0.0 { 0.7 * self.speed + 0.3 * current } else { current };
            self.since = Some((now, done));
        }
    }

    /// Forgets the speed, so time spent paused doesn't count.
    pub fn pause(&mut self) {
        (self.speed, self.since) = (0.0, None);
    }

    /// From 0 to 1.
    pub fn part(&self) -> f32 {
        if self.total == 0 { 0.0 } else { (self.done as f64 / self.total as f64).min(1.0) as f32 }
    }

    /// "12.0 MB / 40.0 MB (30%) • 3.1 MB/s • ETA: 9s"
    pub fn text(&self) -> String {
        let total = if self.total > 0 { format_bytes(self.total) } else { "Unknown size".into() };
        let mut text = format!("{} / {total} ({:.0}%)", format_bytes(self.done), (self.part() * 100.0).floor());
        if self.speed > 0.0 {
            text.push_str(&format!(" • {}", format_speed(self.speed)));
            if self.total > self.done {
                text.push_str(&format!(" • ETA: {}", format_eta((self.total - self.done) as f64 / self.speed)));
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn speed_settles_and_pausing_does_not_count() {
        let (mut m, start) = (Meter::default(), Instant::now());
        for i in 0..=8 {
            m.update(start + Duration::from_millis(250 * i), 250_000 * i, 10_000_000);
        }
        assert!((m.speed - 1_000_000.0).abs() < 1.0);
        assert_eq!(m.text(), "1.9 MB / 9.5 MB (20%) • 976.6 KB/s • ETA: 8s");
        m.pause();
        m.update(start + Duration::from_secs(500), 2_000_000, 10_000_000);
        m.update(start + Duration::from_secs(501), 3_000_000, 10_000_000);
        assert!((m.speed - 1_000_000.0).abs() < 1.0);
    }
}
