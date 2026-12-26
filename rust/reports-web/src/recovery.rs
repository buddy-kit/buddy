//! A small, bounded retry policy shared by network reads and the view.
pub(crate) fn transient(message: &str) -> bool {
    if let Some(status) = message.strip_prefix("HTTP ").and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse::<u16>().ok()) {
        matches!(status, 408 | 425 | 429 | 500..=599)
    } else {
        message.starts_with("Network:") || message.starts_with("Invalid response:")
    }
}
pub(crate) fn delay(attempt: u8) -> f64 {
    (2_f64.powi(i32::from(attempt.min(4)))).min(15.)
}
#[derive(Default, Debug)]
pub(crate) struct Retry {
    attempts: u8,
    at: Option<f64>,
}
impl Retry {
    pub fn failed(&mut self, now: f64, error: &str) {
        self.at = transient(error).then(|| now + delay(self.attempts));
        self.attempts = self.attempts.saturating_add(1);
    }
    pub fn due(&self, now: f64) -> bool { self.at.is_some_and(|at| now >= at) }
    pub fn scheduled(&self) -> bool { self.at.is_some() }
    pub fn started(&mut self) { self.at = None; }
    pub fn reset(&mut self) { *self = Self::default(); }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn retry_only_transient_and_bound_wait() {
        let mut r=Retry::default();
        r.failed(10., "Network: Failed to fetch");
        assert!(!r.due(10.9)); assert!(r.due(11.));
        r.started(); assert!(!r.scheduled());
        for _ in 0..20 { r.failed(30., "HTTP 503 unavailable"); }
        assert!(!r.due(44.9)); assert!(r.due(45.));
        r.failed(50., "HTTP 404 absent"); assert!(!r.scheduled());
        r.reset(); r.failed(0., "HTTP 429"); assert!(r.due(1.));
    }
}
