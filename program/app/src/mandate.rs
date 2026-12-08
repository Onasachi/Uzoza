//! Mandate service: an owner authorises an agent key to spend from a vault,
//! within caps, until an expiry block, to whitelisted payees only.
//!
//! The agent key is a session key. It can never edit its own mandate.

use crate::state::*;
use sails_rs::{cell::RefCell, prelude::*};

#[event]
#[sails_type]
#[derive(Clone, Debug, PartialEq)]
pub enum MandateEvents {
    Granted {
        vault_id: VaultId,
        agent: ActorId,
        terms: MandateTerms,
    },
    Revoked {
        vault_id: VaultId,
        agent: ActorId,
    },
}

/// A mandate as seen by a client: its terms plus how much is left now.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MandateStatus {
    pub mandate: MandateRecord,
    /// What the agent can still spend in the current period, taking a
    /// rollover into account, ignoring the vault balance.
    pub remaining_in_period: u128,
    /// Block at which the current period ends.
    pub period_ends_at: u32,
    pub expired: bool,
}

pub struct MandateService<'a> {
    state: &'a RefCell<RailState>,
}

impl<'a> MandateService<'a> {
    pub fn new(state: &'a RefCell<RailState>) -> Self {
        Self { state }
    }
}

/// Checks the terms an owner proposes.
pub fn validate_terms(terms: &MandateTerms, now: u32) -> RailResult<()> {
    let ok = terms.per_payment_cap > 0
        && terms.period_cap > 0
        && terms.per_payment_cap <= terms.period_cap
        && terms.period_blocks > 0
        && terms.expires_at > now
        && !terms.payees.is_empty()
        && terms.payees.len() <= MAX_PAYEES;
    if ok {
        Ok(())
    } else {
        Err(RailError::InvalidMandate)
    }
}

impl MandateRecord {
    /// Rolls the period over if it has ended. Lazy: called on use, so no
    /// keeper is needed.
    pub fn roll_period(&mut self, now: u32) {
        let elapsed = now.saturating_sub(self.period_start);
        if elapsed >= self.period_blocks {
            // Align to period boundaries so periods do not drift.
            let periods = elapsed / self.period_blocks;
            self.period_start = self
                .period_start
                .saturating_add(periods.saturating_mul(self.period_blocks));
            self.spent_in_period = 0;
        }
    }

    pub fn remaining_in_period(&self) -> u128 {
        self.period_cap.saturating_sub(self.spent_in_period)
    }

    pub fn is_expired(&self, now: u32) -> bool {
        now >= self.expires_at
    }
}

#[service(events = MandateEvents)]
impl MandateService<'_> {
    /// Authorises `agent` to spend from `vault_id` under `terms`. Replaces any
    /// existing mandate for that agent, resetting its period. Owner only.
    #[export(unwrap_result)]
    pub fn grant(
        &mut self,
        vault_id: VaultId,
        agent: ActorId,
        terms: MandateTerms,
    ) -> Result<(), RailError> {
        let caller = Syscall::message_source();
        let now = Syscall::block_height();
        if Syscall::message_value() != 0 {
            return Err(RailError::UnexpectedValue);
        }
        validate_terms(&terms, now)?;
        {
            let mut s = self.state.borrow_mut();
            let vault = s.owned_vault_mut(vault_id, caller)?;
            if vault.owner == agent {
                return Err(RailError::OwnerCannotBeAgent);
            }
            let mut payees = terms.payees.clone();
            payees.sort();
            payees.dedup();
            s.mandates.insert(
                (vault_id, agent),
                MandateRecord {
                    per_payment_cap: terms.per_payment_cap,
                    period_cap: terms.period_cap,
                    period_blocks: terms.period_blocks,
                    expires_at: terms.expires_at,
                    payees,
                    period_start: now,
                    spent_in_period: 0,
                },
            );
        }
        self.emit_event(MandateEvents::Granted {
            vault_id,
            agent,
            terms,
        })
        .expect("emit");
        Ok(())
    }

    /// Ends `agent`'s access to `vault_id` immediately. Owner only. Never
    /// pausable.
    #[export(unwrap_result)]
    pub fn revoke(&mut self, vault_id: VaultId, agent: ActorId) -> Result<(), RailError> {
        let caller = Syscall::message_source();
        if Syscall::message_value() != 0 {
            return Err(RailError::UnexpectedValue);
        }
        {
            let mut s = self.state.borrow_mut();
            s.owned_vault_mut(vault_id, caller)?;
            if s.mandates.remove(&(vault_id, agent)).is_none() {
                return Err(RailError::MandateNotFound);
            }
        }
        self.emit_event(MandateEvents::Revoked { vault_id, agent })
            .expect("emit");
        Ok(())
    }

    /// The mandate for `agent` on `vault_id`, with its live remaining budget.
    #[export]
    pub fn mandate(&self, vault_id: VaultId, agent: ActorId) -> Option<MandateStatus> {
        let now = Syscall::block_height();
        let s = self.state.borrow();
        s.mandates.get(&(vault_id, agent)).map(|m| {
            let mut m = m.clone();
            m.roll_period(now);
            MandateStatus {
                remaining_in_period: m.remaining_in_period(),
                period_ends_at: m.period_start.saturating_add(m.period_blocks),
                expired: m.is_expired(now),
                mandate: m,
            }
        })
    }

    /// Every vault `agent` holds a mandate on.
    #[export]
    pub fn mandates_of(&self, agent: ActorId) -> Vec<VaultId> {
        self.state
            .borrow()
            .mandates
            .keys()
            .filter(|(_, a)| *a == agent)
            .map(|(v, _)| *v)
            .collect()
    }

    /// Every agent with a mandate on `vault_id`.
    #[export]
    pub fn agents_of(&self, vault_id: VaultId) -> Vec<ActorId> {
        self.state
            .borrow()
            .mandates
            .keys()
            .filter(|(v, _)| *v == vault_id)
            .map(|(_, a)| *a)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms() -> MandateTerms {
        MandateTerms {
            per_payment_cap: 10,
            period_cap: 100,
            period_blocks: 50,
            expires_at: 1_000,
            payees: vec![ActorId::from(7)],
        }
    }

    #[test]
    fn valid_terms_pass() {
        assert_eq!(validate_terms(&terms(), 10), Ok(()));
    }

    #[test]
    fn invalid_terms_rejected() {
        let cases: [fn(&mut MandateTerms); 7] = [
            |t| t.per_payment_cap = 0,
            |t| t.period_cap = 0,
            |t| t.per_payment_cap = 101,
            |t| t.period_blocks = 0,
            |t| t.expires_at = 10,
            |t| t.payees.clear(),
            |t| t.payees = (0..33u64).map(ActorId::from).collect(),
        ];
        for f in cases {
            let mut t = terms();
            f(&mut t);
            assert_eq!(validate_terms(&t, 10), Err(RailError::InvalidMandate));
        }
    }

    #[test]
    fn period_rolls_over_lazily_and_aligned() {
        let mut m = MandateRecord {
            per_payment_cap: 10,
            period_cap: 100,
            period_blocks: 50,
            expires_at: 1_000,
            payees: vec![],
            period_start: 0,
            spent_in_period: 90,
        };
        m.roll_period(49);
        assert_eq!(m.spent_in_period, 90);
        m.roll_period(120);
        assert_eq!(m.spent_in_period, 0);
        assert_eq!(m.period_start, 100);
    }
}
