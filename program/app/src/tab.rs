//! Tab service: metered payments for frequent calls.
//!
//! An owner, or an agent within its mandate, reserves an amount from a vault
//! that one provider may draw from, call by call. The provider draws before
//! it serves, so a payer that disappears cannot leave it unpaid, and it can
//! never take more than the tab.
//!
//! VARA tabs: draws below the existential deposit are allowed: they accrue
//! on the tab and are paid out in the reply to the provider's own `draw`
//! call once they reach it. Paying in the reply works for program providers
//! as well as accounts. Whatever is still unpaid when the tab closes becomes
//! credits the provider claims with `claim_credits`.
//!
//! Token tabs: tokens cannot travel in a reply, so each draw moves straight
//! into the provider's token credits, which it claims at any time with
//! `claim_token_credits`. Nobody but the provider can move its credits.

use crate::{state::*, token};
use sails_rs::{
    cell::RefCell,
    meta::{HeaderLength, MINIMAL_HLEN, SailsMessageHeader, ServiceMeta, Version},
    prelude::*,
};

/// Gas reserved, from the opener's gas, for the delayed message that closes
/// a tab when it expires. The close and its reply burn about 1.44 billion
/// gas (measured in `tests/costs.rs`), and waiting costs almost nothing, so
/// this is about 2x that; the unused part is returned.
pub const AUTO_CLOSE_GAS: u64 = 3_000_000_000;
/// Route index of the Tab service in the program (its position among the
/// program's services, starting at 1). Covered by the auto-close tests.
pub const TAB_ROUTE: u8 = 4;

/// The Sails payload for `Tab::close_tab(tab_id)`, sent by the rail to itself.
fn close_tab_payload(tab_id: TabId) -> Vec<u8> {
    let entry_id = <TabService<'static> as ServiceMeta>::METHODS
        .iter()
        .find(|m| m.name == "CloseTab")
        .expect("Tab service exports CloseTab")
        .entry_id;
    let header = SailsMessageHeader::new(
        Version::v1(),
        HeaderLength::new(MINIMAL_HLEN).expect("minimal header length is valid"),
        <TabService<'static> as sails_rs::meta::Identifiable>::INTERFACE_ID,
        TAB_ROUTE,
        entry_id,
    );
    let mut payload = header.to_bytes();
    (tab_id,).encode_to(&mut payload);
    payload
}

/// Schedules a delayed `close_tab` for when the tab expires. Best effort:
/// if the opener's gas cannot cover `AUTO_CLOSE_GAS`, the send is refused,
/// this returns `false` and the tab opens without auto-close; anyone can
/// close it after expiry.
///
/// No `gas_available` pre-check: the node's gas estimator
/// (`gear_calculateGasForHandle`) forbids that syscall, so any client
/// estimating gas for `open_tab` would trap. A gas-limited send is refused
/// with an error the call can handle.
fn schedule_auto_close(tab_id: TabId, delay: u32) -> bool {
    sails_rs::gstd::msg::send_bytes_with_gas_delayed(
        Syscall::program_id(),
        close_tab_payload(tab_id),
        AUTO_CLOSE_GAS,
        0,
        delay,
    )
    .is_ok()
}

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
        asset: Asset,
        amount: u128,
    },
    /// A token credit claim was refused by the token; the credits are back.
    CreditsClaimFailed {
        provider: ActorId,
        asset: Asset,
        amount: u128,
    },
}

/// What `claim_token_credits` did.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// The credits were sent to the provider.
    Claimed { amount: u128 },
    /// The token refused; the credits are still the provider's to claim.
    Failed { amount: u128 },
    /// The token has not answered yet; the rail settles it when it does.
    Pending,
}

/// The result of one draw.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawOutcome {
    pub receipt: Receipt,
    /// VARA: paid to the provider in this reply. Tokens: always zero; the
    /// draw went to `credited`.
    pub paid_out: u128,
    /// Token tabs: added to the provider's token credits by this draw.
    pub credited: u128,
    /// VARA: drawn but not yet paid, waiting to reach the existential
    /// deposit. Tokens: always zero.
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
    ///
    /// The rail schedules a delayed message that closes the tab when it
    /// expires, paid from the opener's gas (`AUTO_CLOSE_GAS`). Anyone can
    /// also close an expired tab, as the fallback.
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
        let tab_id = {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            if limit == 0 || per_draw_cap == 0 || per_draw_cap > limit || expires_at <= now {
                return Err(RailError::InvalidTab);
            }
            if !is_valid_counterparty(provider) {
                return Err(RailError::InvalidPayee);
            }
            let (owner, asset) = {
                let v = s.vault(vault_id)?;
                (v.owner, v.asset)
            };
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
                asset,
                opener,
                provider,
                limit,
                per_draw_cap,
                drawn: 0,
                paid: 0,
                opened_at: now,
                expires_at,
                auto_close: false,
            };
            s.tabs.insert(tab_id, tab);
            s.tabs_by_vault.entry(vault_id).or_default().insert(tab_id);
            s.tabs_by_provider
                .entry(provider)
                .or_default()
                .insert(tab_id);
            tab_id
        };
        // An expired tab closes itself through a delayed message.
        let auto_close = schedule_auto_close(tab_id, expires_at - now);
        let tab = {
            let mut s = self.state.borrow_mut();
            let tab = s.tabs.get_mut(&tab_id).expect("tab was just opened");
            tab.auto_close = auto_close;
            tab.clone()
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
            let asset = tab.asset;
            let unsettled = tab.unsettled();
            // VARA is paid in this reply once it reaches the existential
            // deposit. Tokens go straight to the provider's credits.
            let (paid_out, credited) = match asset {
                Asset::Vara if ensure_transferable(unsettled).is_ok() => (unsettled, 0),
                Asset::Vara => (0, 0),
                Asset::Token(_) => (0, unsettled),
            };
            tab.paid += paid_out + credited;
            let (vault_id, unsettled, remaining) = (tab.vault_id, tab.unsettled(), tab.undrawn());
            if s.vault_ref_used(vault_id, call_ref) {
                return Err(RailError::DuplicateCallRef);
            }
            s.vault_mut(vault_id)?.reserved -= paid_out + credited;
            s.credit(provider, asset, credited);
            let receipt = s.record_vault_receipt(
                ReceiptKind::Draw,
                asset,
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
                credited,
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

    /// Pays the caller all its VARA credits from closed tabs, in the reply.
    /// Never pausable. Credits below the existential deposit stay until more
    /// accrue.
    #[export(unwrap_result)]
    pub fn claim_credits(&mut self) -> Result<CommandReply<u128>, RailError> {
        let provider = Syscall::message_source();
        ensure_no_value()?;
        let key = (provider, Asset::Vara);
        let amount = {
            let mut s = self.state.borrow_mut();
            let amount = s.credits.get(&key).copied().unwrap_or(0);
            if amount == 0 {
                return Err(RailError::NoCredits);
            }
            ensure_transferable(amount)?;
            s.credits.remove(&key);
            amount
        };
        self.emit_event(TabEvents::CreditsClaimed {
            provider,
            asset: Asset::Vara,
            amount,
        })
        .expect("emit");
        Ok(CommandReply::new(amount).with_value(amount))
    }

    /// Sends the caller all its credits in `token`. Never pausable by the
    /// rail. If the token refuses (for example its own admin paused it), the
    /// credits stay the provider's and the result is `Failed`.
    #[export(unwrap_result)]
    pub async fn claim_token_credits(&mut self, token: ActorId) -> Result<ClaimOutcome, RailError> {
        let provider = Syscall::message_source();
        ensure_no_value()?;
        let asset = Asset::Token(token);
        let key = (provider, asset);
        let amount = {
            let mut s = self.state.borrow_mut();
            let amount = s.credits.remove(&key).unwrap_or(0);
            if amount == 0 {
                return Err(RailError::NoCredits);
            }
            amount
        };
        let state = for_hook(self.state);
        let outcome = send_settled(token, token::transfer(provider, amount), None, 0, move |reply| {
            // A refusal moved nothing: the credits go back. A confirmed or
            // unclear transfer counts as paid.
            if token::moved(token::TRANSFER, reply.as_ref()) == token::Moved::No {
                state.borrow_mut().credit(provider, asset, amount);
                ClaimOutcome::Failed { amount }
            } else {
                ClaimOutcome::Claimed { amount }
            }
        })
        .await
        .unwrap_or(ClaimOutcome::Pending);
        let event = match outcome {
            ClaimOutcome::Claimed { amount } => Some(TabEvents::CreditsClaimed { provider, asset, amount }),
            ClaimOutcome::Failed { amount } => Some(TabEvents::CreditsClaimFailed { provider, asset, amount }),
            ClaimOutcome::Pending => None,
        };
        if let Some(event) = event {
            self.emit_event(event).expect("emit");
        }
        Ok(outcome)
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

    /// Every open tab `provider` can draw from, across all vaults.
    #[export]
    pub fn tabs_of_provider(&self, provider: ActorId) -> Vec<(TabId, TabInfo)> {
        let s = self.state.borrow();
        s.tabs_by_provider
            .get(&provider)
            .into_iter()
            .flatten()
            .filter_map(|id| s.tabs.get(id).map(|t| (*id, t.clone())))
            .collect()
    }

    /// Credits `provider` can claim in `asset`.
    #[export]
    pub fn credits_of(&self, provider: ActorId, asset: Asset) -> u128 {
        self.state
            .borrow()
            .credits
            .get(&(provider, asset))
            .copied()
            .unwrap_or(0)
    }
}
