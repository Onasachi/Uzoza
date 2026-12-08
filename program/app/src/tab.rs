//! Tab service: metered payments for frequent calls.
//!
//! An owner, or an agent within its mandate, reserves an amount from a vault
//! that one provider may draw from, call by call. The provider draws before
//! it serves, so a payer that disappears cannot leave it unpaid, and it can
//! never take more than the tab.
//!
//! Draws below the existential deposit are allowed: they accrue on the tab
//! and are paid out in the reply to the provider's own `draw` call once they
//! reach it. Paying in the reply works for program providers as well as
//! accounts. Whatever is still unpaid when the tab closes becomes credits
//! the provider claims with `claim_credits`; nobody else can move them.

use crate::state::*;
use sails_rs::{cell::RefCell, prelude::*};

#[event]
#[sails_type]
#[derive(Clone, Debug, PartialEq)]
pub enum TabEvents {
    Opened {
        tab_id: TabId,
        tab: TabInfo,
    },
    /// One draw. The receipt is the permanent record; `paid_out` is what
    /// went to the provider with this draw.
    Drawn {
        receipt: Receipt,
        paid_out: u128,
    },
    Closed(TabSettlement),
    CreditsClaimed {
        provider: ActorId,
        amount: u128,
    },
}

/// The result of one draw.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawOutcome {
    pub receipt: Receipt,
    /// Paid to the provider in this reply.
    pub paid_out: u128,
    /// Drawn but not yet paid, waiting to reach the existential deposit.
    pub unsettled: u128,
    /// What can still be drawn from the tab.
    pub remaining: u128,
}

pub struct TabService<'a> {
    state: &'a RefCell<RailState>,
}

impl<'a> TabService<'a> {
    pub fn new(state: &'a RefCell<RailState>) -> Self {
        Self { state }
    }
}

#[service(events = TabEvents)]
impl TabService<'_> {
    /// Reserves `limit` from `vault_id` for `provider` to draw from, at most
    /// `per_draw_cap` a call, until `expires_at`. Pausable.
    ///
    /// The owner can open a tab for any provider. An agent can only open one
    /// within its mandate: the provider must be a whitelisted payee,
    /// `per_draw_cap` at most its per-payment cap, the tab may not outlive
    /// the mandate, and the whole `limit` counts against its period and
    /// lifetime budgets when the tab opens. Undrawn amounts return to the
    /// vault on close but not to the agent's budget.
    #[export(unwrap_result)]
    pub fn open_tab(
        &mut self,
        vault_id: VaultId,
        provider: ActorId,
        limit: u128,
        per_draw_cap: u128,
        expires_at: u32,
    ) -> Result<TabId, RailError> {
        let opener = Syscall::message_source();
        let now = Syscall::block_height();
        ensure_no_value()?;
        let (tab_id, tab) = {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            if limit == 0 || per_draw_cap == 0 || per_draw_cap > limit || expires_at <= now {
                return Err(RailError::InvalidTab);
            }
            if !is_valid_counterparty(provider) {
                return Err(RailError::InvalidPayee);
            }
            let owner = s.vault(vault_id)?.owner;
            if opener != owner {
                let mandate = s
                    .mandates
                    .get_mut(&(vault_id, opener))
                    .ok_or(RailError::MandateNotFound)?;
                if mandate.is_expired(now) {
                    return Err(RailError::MandateExpired);
                }
                if mandate.payees.binary_search(&provider).is_err() {
                    return Err(RailError::PayeeNotAllowed);
                }
                if per_draw_cap > mandate.per_payment_cap || expires_at > mandate.expires_at {
                    return Err(RailError::InvalidTab);
                }
                mandate.reserve(limit, now)?;
            }
            if s.open_tab_count(vault_id) >= MAX_OPEN_TABS_PER_VAULT {
                return Err(RailError::TooManyTabs);
            }
            let vault = s.vault_mut(vault_id)?;
            if limit > vault.balance {
                return Err(RailError::InsufficientBalance);
            }
            vault.balance -= limit;
            vault.reserved += limit;

            let tab_id = s.next_tab_id;
            s.next_tab_id += 1;
            let tab = TabInfo {
                vault_id,
                opener,
                provider,
                limit,
                per_draw_cap,
                drawn: 0,
                paid: 0,
                opened_at: now,
                expires_at,
            };
            s.tabs.insert(tab_id, tab.clone());
            s.tabs_by_vault.entry(vault_id).or_default().insert(tab_id);
            (tab_id, tab)
        };
        self.emit_event(TabEvents::Opened { tab_id, tab })
            .expect("emit");
        Ok(tab_id)
    }

    /// Takes `amount` from the tab for one call, identified by `call_ref`.
    /// Provider only, before the tab expires. Pausable.
    ///
    /// Once the drawn but unpaid amount reaches the existential deposit it
    /// is all paid to the provider in this reply.
    #[export(unwrap_result)]
    pub fn draw(
        &mut self,
        tab_id: TabId,
        amount: u128,
        call_ref: H256,
    ) -> Result<CommandReply<DrawOutcome>, RailError> {
        let provider = Syscall::message_source();
        let now = Syscall::block_height();
        ensure_no_value()?;
        let outcome = {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            let tab = s.tabs.get_mut(&tab_id).ok_or(RailError::TabNotFound)?;
            if tab.provider != provider {
                return Err(RailError::NotTabProvider);
            }
            if tab.is_expired(now) {
                return Err(RailError::TabExpired);
            }
            if amount == 0 {
                return Err(RailError::ZeroAmount);
            }
            if amount > tab.per_draw_cap {
                return Err(RailError::PerDrawCapExceeded);
            }
            if amount > tab.undrawn() {
                return Err(RailError::TabLimitExceeded);
            }
            tab.drawn += amount;
            let unsettled = tab.unsettled();
            let paid_out = if ensure_transferable(unsettled).is_ok() {
                tab.paid += unsettled;
                unsettled
            } else {
                0
            };
            let (vault_id, unsettled, remaining) = (tab.vault_id, tab.unsettled(), tab.undrawn());
            if s.vault_ref_used(vault_id, call_ref) {
                return Err(RailError::DuplicateCallRef);
            }
            s.vault_mut(vault_id)?.reserved -= paid_out;
            let receipt = s.record_vault_receipt(
                ReceiptKind::Draw,
                vault_id,
                Some(tab_id),
                provider,
                provider,
                amount,
                call_ref,
                now,
            );
            DrawOutcome {
                receipt,
                paid_out,
                unsettled,
                remaining,
            }
        };
        self.emit_event(TabEvents::Drawn {
            receipt: outcome.receipt.clone(),
            paid_out: outcome.paid_out,
        })
        .expect("emit");
        let paid_out = outcome.paid_out;
        Ok(CommandReply::new(outcome).with_value(paid_out))
    }

    /// Closes the tab. The undrawn amount goes back to the vault. Drawn but
    /// unpaid amounts are paid to the provider in this reply if the provider
    /// closes and they reach the existential deposit; otherwise they become
    /// the provider's credits.
    ///
    /// The vault owner, the agent that opened the tab and the provider can
    /// close it at any time; after it expires, anyone can. Never pausable.
    #[export(unwrap_result)]
    pub fn close_tab(&mut self, tab_id: TabId) -> Result<CommandReply<TabSettlement>, RailError> {
        let caller = Syscall::message_source();
        let now = Syscall::block_height();
        ensure_no_value()?;
        let settlement = {
            let mut s = self.state.borrow_mut();
            let tab = s.tabs.get(&tab_id).ok_or(RailError::TabNotFound)?;
            let owner = s.vault(tab.vault_id)?.owner;
            let is_provider = caller == tab.provider;
            let allowed =
                caller == owner || caller == tab.opener || is_provider || tab.is_expired(now);
            if !allowed {
                return Err(RailError::TabCloseNotAllowed);
            }
            s.settle_tab(tab_id, is_provider)?
        };
        self.emit_event(TabEvents::Closed(settlement.clone()))
            .expect("emit");
        let paid = settlement.paid_to_provider;
        Ok(CommandReply::new(settlement).with_value(paid))
    }

    /// Pays the caller all its credits from closed tabs, in the reply.
    /// Never pausable. Credits below the existential deposit stay until more
    /// accrue.
    #[export(unwrap_result)]
    pub fn claim_credits(&mut self) -> Result<CommandReply<u128>, RailError> {
        let provider = Syscall::message_source();
        ensure_no_value()?;
        let amount = {
            let mut s = self.state.borrow_mut();
            let amount = s.credits.get(&provider).copied().unwrap_or(0);
            if amount == 0 {
                return Err(RailError::NoCredits);
            }
            ensure_transferable(amount)?;
            s.credits.remove(&provider);
            amount
        };
        self.emit_event(TabEvents::CreditsClaimed { provider, amount })
            .expect("emit");
        Ok(CommandReply::new(amount).with_value(amount))
    }

    /// One open tab.
    #[export]
    pub fn tab(&self, tab_id: TabId) -> Option<TabInfo> {
        self.state.borrow().tabs.get(&tab_id).cloned()
    }

    /// Every open tab on `vault_id`.
    #[export]
    pub fn tabs_of(&self, vault_id: VaultId) -> Vec<(TabId, TabInfo)> {
        let s = self.state.borrow();
        s.tabs_by_vault
            .get(&vault_id)
            .into_iter()
            .flatten()
            .filter_map(|id| s.tabs.get(id).map(|t| (*id, t.clone())))
            .collect()
    }

    /// Credits `provider` can claim.
    #[export]
    pub fn credits_of(&self, provider: ActorId) -> u128 {
        self.state
            .borrow()
            .credits
            .get(&provider)
            .copied()
            .unwrap_or(0)
    }
}
