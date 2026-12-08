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
    /// The mandate ended. Tabs the agent had open on the vault were closed.
    Revoked {
        vault_id: VaultId,
        agent: ActorId,
        closed_tabs: Vec<TabSettlement>,
    },
}

/// A mandate as seen by a client: its terms plus how much is left now.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MandateStatus {
    pub mandate: MandateRecord,
    /// What the agent can still spend in the current period, taking a
    /// rollover and the lifetime cap into account, ignoring the vault balance.
    pub remaining_in_period: u128,
    /// What the agent can still spend over the mandate's life.
    pub remaining_lifetime: u128,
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

/// Checks the shape of the terms an owner proposes. Payee identity is
/// checked separately by [`validate_payees`].
pub fn validate_terms(terms: &MandateTerms, now: u32) -> RailResult<()> {
    let ok = terms.per_payment_cap > 0
        && terms.period_cap > 0
        && terms.per_payment_cap <= terms.period_cap
        && terms.per_payment_cap <= terms.lifetime_cap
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

/// No payee may be the zero address or the rail itself.
pub fn validate_payees(payees: &[ActorId]) -> RailResult<()> {
    if payees.iter().all(|p| is_valid_counterparty(*p)) {
        Ok(())
    } else {
        Err(RailError::InvalidPayee)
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

    pub fn remaining_lifetime(&self) -> u128 {
        self.lifetime_cap.saturating_sub(self.spent_total)
    }

    /// What can be spent now: the smaller of the period and lifetime budgets.
    pub fn remaining_in_period(&self) -> u128 {
        self.period_cap
            .saturating_sub(self.spent_in_period)
            .min(self.remaining_lifetime())
    }

    pub fn is_expired(&self, now: u32) -> bool {
        now >= self.expires_at
    }

    /// Checks `amount` against the per-payment, period and lifetime caps,
    /// rolling the period first, and records the spend if it fits.
    pub fn spend(&mut self, amount: u128, now: u32) -> RailResult<()> {
        if amount > self.per_payment_cap {
            return Err(RailError::PerPaymentCapExceeded);
        }
        self.roll_period(now);
        if amount > self.remaining_lifetime() {
            return Err(RailError::LifetimeCapExceeded);
        }
        if amount > self.period_cap.saturating_sub(self.spent_in_period) {
            return Err(RailError::PeriodBudgetExceeded);
        }
        self.spent_in_period += amount;
        self.spent_total += amount;
        Ok(())
    }

    /// Counts a tab's `limit` against the period and lifetime budgets. The
    /// per-payment cap applies to each draw instead.
    pub fn reserve(&mut self, amount: u128, now: u32) -> RailResult<()> {
        self.roll_period(now);
        if amount > self.remaining_lifetime() {
            return Err(RailError::LifetimeCapExceeded);
        }
        if amount > self.period_cap.saturating_sub(self.spent_in_period) {
            return Err(RailError::PeriodBudgetExceeded);
        }
        self.spent_in_period += amount;
        self.spent_total += amount;
        Ok(())
    }

    /// Gives back a spend that did not go through. Only the current period's
    /// budget is restored; a spend from an earlier period stays spent there.
    pub fn refund(&mut self, amount: u128, spent_at: u32) {
        self.spent_total = self.spent_total.saturating_sub(amount);
        if spent_at >= self.period_start {
            self.spent_in_period = self.spent_in_period.saturating_sub(amount);
        }
    }
}

#[service(events = MandateEvents)]
impl MandateService<'_> {
    /// Authorises `agent` to spend from `vault_id` under `terms`. Replaces any
    /// existing mandate for that agent, resetting its spend counters. Owner
    /// only. Allowed while paused, since it moves no value.
    #[export(unwrap_result)]
    pub fn grant(
        &mut self,
        vault_id: VaultId,
        agent: ActorId,
        terms: MandateTerms,
    ) -> Result<(), RailError> {
        let caller = Syscall::message_source();
        let now = Syscall::block_height();
        ensure_no_value()?;
        validate_terms(&terms, now)?;
        validate_payees(&terms.payees)?;
        if !is_valid_counterparty(agent) {
            return Err(RailError::InvalidAgent);
        }
        {
            let mut s = self.state.borrow_mut();
            let vault = s.owned_vault_mut(vault_id, caller)?;
            if vault.owner == agent {
                return Err(RailError::OwnerCannotBeAgent);
            }
            let replacing = s.mandates.contains_key(&(vault_id, agent));
            if !replacing && s.agents_of(vault_id).count() >= MAX_AGENTS_PER_VAULT {
                return Err(RailError::TooManyAgents);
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
                    lifetime_cap: terms.lifetime_cap,
                    expires_at: terms.expires_at,
                    payees,
                    period_start: now,
                    spent_in_period: 0,
                    spent_total: 0,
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

    /// Ends `agent`'s access to `vault_id` immediately and closes every tab
    /// it opened on the vault: undrawn amounts return to the vault, drawn
    /// but unpaid amounts become the providers' credits. Owner only. Never
    /// pausable.
    #[export(unwrap_result)]
    pub fn revoke(&mut self, vault_id: VaultId, agent: ActorId) -> Result<(), RailError> {
        let caller = Syscall::message_source();
        ensure_no_value()?;
        let closed_tabs = {
            let mut s = self.state.borrow_mut();
            s.owned_vault_mut(vault_id, caller)?;
            if s.mandates.remove(&(vault_id, agent)).is_none() {
                return Err(RailError::MandateNotFound);
            }
            let tab_ids: Vec<TabId> = s
                .tabs_by_vault
                .get(&vault_id)
                .into_iter()
                .flatten()
                .copied()
                .filter(|id| s.tabs.get(id).is_some_and(|t| t.opener == agent))
                .collect();
            tab_ids
                .into_iter()
                .map(|id| s.settle_tab(id, false))
                .collect::<RailResult<Vec<_>>>()?
        };
        self.emit_event(MandateEvents::Revoked {
            vault_id,
            agent,
            closed_tabs,
        })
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
                remaining_lifetime: m.remaining_lifetime(),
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
        self.state.borrow().agents_of(vault_id).collect()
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
            lifetime_cap: 250,
            expires_at: 1_000,
            payees: vec![ActorId::from(7)],
        }
    }

    fn record() -> MandateRecord {
        let t = terms();
        MandateRecord {
            per_payment_cap: t.per_payment_cap,
            period_cap: t.period_cap,
            period_blocks: t.period_blocks,
            lifetime_cap: t.lifetime_cap,
            expires_at: t.expires_at,
            payees: t.payees,
            period_start: 0,
            spent_in_period: 0,
            spent_total: 0,
        }
    }

    #[test]
    fn valid_terms_pass() {
        assert_eq!(validate_terms(&terms(), 10), Ok(()));
    }

    #[test]
    fn invalid_terms_rejected() {
        let cases: [fn(&mut MandateTerms); 9] = [
            |t| t.per_payment_cap = 0,
            |t| t.period_cap = 0,
            |t| t.per_payment_cap = 101,
            |t| t.lifetime_cap = 9,
            |t| t.period_blocks = 0,
            |t| t.expires_at = 10,
            |t| t.expires_at = 9,
            |t| t.payees.clear(),
            |t| t.payees = (0..33u64).map(ActorId::from).collect(),
        ];
        for (i, f) in cases.into_iter().enumerate() {
            let mut t = terms();
            f(&mut t);
            assert_eq!(
                validate_terms(&t, 10),
                Err(RailError::InvalidMandate),
                "case {i}"
            );
        }
    }

    #[test]
    fn exactly_max_payees_is_valid() {
        let mut t = terms();
        t.payees = (1..=MAX_PAYEES as u64).map(ActorId::from).collect();
        assert_eq!(validate_terms(&t, 10), Ok(()));
    }

    #[test]
    fn period_rolls_over_lazily_and_aligned() {
        let mut m = record();
        m.spent_in_period = 90;
        m.roll_period(49);
        assert_eq!(m.spent_in_period, 90);
        m.roll_period(120);
        assert_eq!(m.spent_in_period, 0);
        assert_eq!(m.period_start, 100);
    }

    #[test]
    fn roll_period_near_u32_max_does_not_overflow() {
        let mut m = record();
        m.period_blocks = u32::MAX;
        m.period_start = 5;
        m.roll_period(u32::MAX);
        assert_eq!(m.period_start, 5);
        m.period_blocks = 7;
        m.spent_in_period = 3;
        m.roll_period(u32::MAX);
        assert_eq!((u32::MAX - m.period_start) % 7, (u32::MAX - 5) % 7);
        assert!(u32::MAX - m.period_start < 7);
        assert_eq!(m.spent_in_period, 0);
    }

    #[test]
    fn spend_checks_caps_in_order() {
        let mut m = record();
        assert_eq!(m.spend(11, 0), Err(RailError::PerPaymentCapExceeded));
        for _ in 0..10 {
            m.spend(10, 0).unwrap();
        }
        // Period of 100 is used up.
        assert_eq!(m.spend(1, 0), Err(RailError::PeriodBudgetExceeded));
        // Next period: 100 more, then the lifetime cap of 250 bites.
        for _ in 0..10 {
            m.spend(10, 50).unwrap();
        }
        for _ in 0..5 {
            m.spend(10, 100).unwrap();
        }
        assert_eq!(m.spent_total, 250);
        assert_eq!(m.remaining_in_period(), 0);
        assert_eq!(m.spend(1, 100), Err(RailError::LifetimeCapExceeded));
        assert_eq!(m.spend(1, 10_000), Err(RailError::LifetimeCapExceeded));
    }

    #[test]
    fn refund_restores_budget() {
        let mut m = record();
        m.spend(10, 3).unwrap();
        m.refund(10, 3);
        assert_eq!(m.spent_in_period, 0);
        assert_eq!(m.spent_total, 0);
        // A refund for a spend in an earlier period only restores the lifetime budget.
        m.spend(10, 3).unwrap();
        m.roll_period(60);
        m.spend(5, 60).unwrap();
        m.refund(10, 3);
        assert_eq!(m.spent_in_period, 5);
        assert_eq!(m.spent_total, 5);
    }
}
