use crate::model::Hlc;
use parking_lot::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or_default()
}

pub struct LogicalClock {
    node_id: String,
    state: Mutex<(i64, u64)>,
}

impl LogicalClock {
    pub fn new(node_id: String) -> Self {
        Self {
            node_id,
            state: Mutex::default(),
        }
    }

    pub fn tick(&self) -> Hlc {
        let mut state = self.state.lock();
        advance(&mut state);
        Hlc {
            physical_ms: state.0,
            logical: state.1,
            node_id: self.node_id.clone(),
        }
    }

    pub fn observe(&self, remote: &Hlc) {
        let mut state = self.state.lock();
        *state = (*state).max((remote.physical_ms, remote.logical));
        advance(&mut state);
    }
}

fn advance((physical_ms, logical): &mut (i64, u64)) {
    let now = now_millis();
    if now > *physical_ms {
        (*physical_ms, *logical) = (now, 0);
    } else {
        *logical = logical.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_are_monotonic_for_one_node() {
        let clock = LogicalClock::new("node-a".to_string());
        let first = clock.tick();
        let second = clock.tick();
        assert!(second.compare(&first).is_gt());
    }

    #[test]
    fn ticks_follow_remote_clock_until_wall_clock_catches_up() {
        let clock = LogicalClock::new("node-a".to_string());
        let remote = Hlc {
            physical_ms: now_millis() + 10_000,
            logical: 9,
            node_id: "node-b".to_string(),
        };
        clock.observe(&remote);
        let first = clock.tick();
        assert_eq!(first.node_id, "node-a");
        assert_eq!(first.physical_ms, remote.physical_ms);
        assert!(first.compare(&remote).is_gt());

        clock.observe(&remote);
        assert!(clock.tick().compare(&first).is_gt());
    }
}
