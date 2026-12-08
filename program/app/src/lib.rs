#![no_std]

use core::cell::RefCell;
use sails_rs::prelude::*;

/// Maximum number of call records retained in history.
///
/// On-chain programs pay for storage, so any collection growing without
/// bound is a permanent state-bomb. Cap unbounded collections at a fixed
/// size — here we keep the most recent calls, dropping the oldest when full.
const MAX_HISTORY: usize = 16;

/// A record of a single call into the service.
///
/// `#[sails_rs::sails_type]` derives `Encode`, `Decode`, `TypeInfo`, and
/// `ReflectHash` with the right crate paths — required for any custom type
/// that crosses a service boundary (parameter, return value, or state).
#[sails_rs::sails_type]
#[derive(Clone, Debug, PartialEq)]
pub struct CallRecord {
    pub caller: ActorId,
    pub block: u32,
}

/// State for the `UzozaRail` service.
#[derive(Default, Clone)]
pub struct UzozaRailState {
    pub history: Vec<CallRecord>,
}

/// Events emitted by the `UzozaRail` service.
#[sails_rs::event]
#[sails_rs::sails_type]
pub enum UzozaRailEvents {
    CalledBy { caller: ActorId },
}

struct UzozaRail<S: StateMut<Item = UzozaRailState, Error = Infallible> = RefCell<UzozaRailState>> {
    state: S,
}

impl<S: StateMut<Item = UzozaRailState, Error = Infallible>> UzozaRail<S> {
    pub fn new(state: S) -> Self {
        Self { state }
    }
}

#[sails_rs::service(events = UzozaRailEvents)]
impl<S: StateMut<Item = UzozaRailState, Error = Infallible>> UzozaRail<S> {
    // Service's method (command)
    #[export]
    pub fn do_something(&mut self) -> String {
        let caller = Syscall::message_source();
        let block = Syscall::block_height();
        {
            let mut state = self.state.get_mut();
            // Cap history at MAX_HISTORY: drop the oldest entry when full.
            if state.history.len() == MAX_HISTORY {
                state.history.remove(0);
            }
            state.history.push(CallRecord { caller, block });
        }
        self.emit_event(UzozaRailEvents::CalledBy { caller }).unwrap();
        "Hello from UzozaRail!".to_string()
    }

    // Query returning a custom-DTO collection. Service methods hash every
    // parameter and return type via `ReflectHash`, so `CallRecord` must derive
    // it — which `#[sails_rs::sails_type]` handles for us.
    #[export]
    pub fn get_history(&self) -> Vec<CallRecord> {
        self.state.get().history.clone()
    }
}

#[derive(Default)]
pub struct Program {
    uzoza_rail_state: RefCell<UzozaRailState>,
}

#[sails_rs::program]
impl Program {
    // Program's constructor
    pub fn create() -> Self {
        Self::default()
    }

    // Exposed service
    pub fn uzoza_rail(&self) -> UzozaRail<&RefCell<UzozaRailState>> {
        UzozaRail::new(&self.uzoza_rail_state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sails_rs::gstd::services::Service as _;

    #[test]
    fn service_returns_empty_history() {
        Syscall::with_message_source(ActorId::from(42));
        let state = RefCell::new(UzozaRailState::default());
        let service = UzozaRail::new(&state).expose(0);
        assert!(service.get_history().is_empty());
    }

    #[test]
    fn service_do_something() {
        let actor = ActorId::from(42);
        Syscall::with_message_source(actor);
        Syscall::with_block_height(7);
        let state = RefCell::new(UzozaRailState::default());
        let mut service = UzozaRail::new(&state).expose(0);
        let res = service.do_something();
        assert_eq!("Hello from UzozaRail!", res);

        let history = service.get_history();
        assert_eq!(
            vec![CallRecord {
                caller: actor,
                block: 7
            }],
            history
        );
    }

    #[test]
    fn service_history_is_capped() {
        let actor = ActorId::from(42);
        Syscall::with_message_source(actor);
        let state = RefCell::new(UzozaRailState::default());
        let mut service = UzozaRail::new(&state).expose(0);

        // Drive past the cap: oldest entries must be evicted.
        for i in 0..(MAX_HISTORY + 5) {
            Syscall::with_block_height(i as u32);
            let _ = service.do_something();
        }

        let history = service.get_history();
        assert_eq!(MAX_HISTORY, history.len());
        // Blocks 0..=4 were evicted; the retained window is `5..MAX_HISTORY+5`.
        let expected: Vec<CallRecord> = (5..(MAX_HISTORY + 5) as u32)
            .map(|block| CallRecord {
                caller: actor,
                block,
            })
            .collect();
        assert_eq!(expected, history);
    }
}
