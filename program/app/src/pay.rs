//! Pay service: an agent key pays a whitelisted payee from a vault, and
//! anyone can forward attached VARA (`pay_direct`) or a registered token
//! (`pay_direct_token`) to a payee.
//!
//! Every payment goes straight to the payee in the same call. The program
//! never holds a pooled provider balance.
//!
//! A payment is debited first, then sent, then the rail waits for the
//! delivery result. If the payee does not accept the value (a program
//! cannot run on the zero gas the rail sends with), it comes back to the
//! rail, and the rail credits it back: to the vault and the mandate budget
//! for `pay`, to the payer in the reply for `pay_direct`. Token payments
//! work the same way: if the token refuses the transfer, nothing moved and
//! the vault and budget are credited back. Nothing is ever stranded. After the wait no call returns an error, because an error at
//! that point could not undo the first half of the call; the outcome says
//! what happened instead.

use crate::{state::*, token};
use sails_rs::{cell::RefCell, prelude::*};

/// Most receipts one `recent_receipts` query returns.
pub const MAX_RECEIPTS_PER_QUERY: u32 = 100;

#[event]
#[sails_type]
#[derive(Clone, Debug, PartialEq)]
pub enum PayEvents {
    /// A payment was delivered. This event is the permanent receipt.
    Paid(Receipt),
    /// The payee did not accept a payment and it was credited back.
    Bounced {
        vault_id: Option<VaultId>,
        agent: ActorId,
        payee: ActorId,
        amount: u128,
        call_ref: H256,
    },
}

/// What happened to a payment once the rail has heard back from the payee.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PayOutcome {
    /// Delivered; here is the receipt.
    Paid(Receipt),
    /// The payee did not accept the value. `pay`: the amount is back in the
    /// vault and the mandate budget. `pay_direct`: the amount is back with
    /// the payer, in the reply. The `call_ref` can be used again.
    Bounced { amount: u128 },
    /// The reply has not arrived yet. The rail settles the payment the
    /// moment it does; check `receipt_for` / `direct_receipt_for` later. The
    /// `call_ref` stays used until then.
    Pending,
}

pub struct PayService<'a> {
    state: &'a RefCell<RailState>,
}

impl<'a> PayService<'a> {
    pub fn new(state: &'a RefCell<RailState>) -> Self {
        Self { state }
    }
}

/// Runs every check of `pay` in the order the plan fixes, then debits the
/// vault and the mandate's budgets. Returns the vault's asset; the caller
/// sends it.
pub fn authorize_and_debit(
    s: &mut RailState,
    agent: ActorId,
    vault_id: VaultId,
    payee: ActorId,
    amount: u128,
    call_ref: H256,
    now: u32,
) -> RailResult<Asset> {
    // 1. Program is not paused.
    s.ensure_not_paused()?;
    if amount == 0 {
        return Err(RailError::ZeroAmount);
    }
    let asset = s.vault(vault_id)?.asset;
    // Only VARA has an existential deposit; tokens can move any amount.
    if asset == Asset::Vara {
        ensure_transferable(amount)?;
    }
    // 2. Caller holds a live mandate on this vault.
    let mandate = s
        .mandates
        .get_mut(&(vault_id, agent))
        .ok_or(RailError::MandateNotFound)?;
    if mandate.is_expired(now) {
        return Err(RailError::MandateExpired);
    }
    // 3. Payee is on the whitelist.
    if mandate.payees.binary_search(&payee).is_err() {
        return Err(RailError::PayeeNotAllowed);
    }
    // 4 + 5. Per-payment cap, then the period and lifetime budgets.
    mandate.spend(amount, now)?;
    // 6. Vault balance covers the amount.
    let vault = s.vault_mut(vault_id)?;
    if amount > vault.balance {
        return Err(RailError::InsufficientBalance);
    }
    vault.balance -= amount;
    vault.in_flight += amount;
    // 7. call_ref has not been used before on this vault.
    if s.vault_ref_used(vault_id, call_ref) {
        return Err(RailError::DuplicateCallRef);
    }
    s.pending_refs.insert((vault_id, call_ref));
    Ok(asset)
}

/// Settles a `pay` once the payee (VARA) or token has answered. Runs in the
/// reply hook; must not panic. `returned` is what came back: all of it if
/// the transfer was refused, none if it was delivered.
#[allow(clippy::too_many_arguments)]
fn settle_pay(
    state: &RefCell<RailState>,
    asset: Asset,
    vault_id: VaultId,
    agent: ActorId,
    payee: ActorId,
    amount: u128,
    call_ref: H256,
    now: u32,
    returned: u128,
) -> PayOutcome {
    let mut s = state.borrow_mut();
    s.pending_refs.remove(&(vault_id, call_ref));
    // A vault with value in flight cannot be closed, so it exists.
    if let Some(vault) = s.vaults.get_mut(&vault_id) {
        vault.in_flight = vault.in_flight.saturating_sub(amount);
        vault.balance = vault.balance.saturating_add(returned);
    }
    if returned == 0 {
        PayOutcome::Paid(s.record_vault_receipt(
            ReceiptKind::Pay,
            asset,
            vault_id,
            None,
            agent,
            payee,
            amount,
            call_ref,
            now,
        ))
    } else {
        if let Some(m) = s.mandates.get_mut(&(vault_id, agent)) {
            m.refund(returned, now);
        }
        PayOutcome::Bounced { amount: returned }
    }
}

#[service(events = PayEvents)]
impl PayService<'_> {
    /// Emits the event for a settled payment. Nothing is emitted while it
    /// is pending.
    fn emit_outcome(&mut self, vault_id: Option<VaultId>, agent: ActorId, payee: ActorId, call_ref: H256, outcome: &PayOutcome) {
        let event = match outcome {
            PayOutcome::Paid(receipt) => PayEvents::Paid(receipt.clone()),
            PayOutcome::Bounced { amount } => PayEvents::Bounced {
                vault_id,
                agent,
                payee,
                amount: *amount,
                call_ref,
            },
            PayOutcome::Pending => return,
        };
        self.emit_event(event).expect("emit");
    }
    /// Pays `amount` from `vault_id` to `payee`, signed by an agent key
    /// holding a mandate on the vault.
    ///
    /// Errors are returned before any value moves. Once sent, the call
    /// returns `Paid` with the receipt, or `Bounced` if the payee (or the
    /// token) did not accept it, in which case everything is credited back.
    /// The books are settled in the reply hook, so they are right even if
    /// this call runs out of gas after sending; `Pending` means the reply
    /// has not arrived yet and is settled the moment it does.
    #[export(unwrap_result)]
    pub async fn pay(
        &mut self,
        vault_id: VaultId,
        payee: ActorId,
        amount: u128,
        call_ref: H256,
    ) -> Result<PayOutcome, RailError> {
        let agent = Syscall::message_source();
        let now = Syscall::block_height();
        ensure_no_value()?;
        // 8. Debit state first, then send...
        let asset = authorize_and_debit(
            &mut self.state.borrow_mut(),
            agent,
            vault_id,
            payee,
            amount,
            call_ref,
            now,
        )?;
        let state = for_hook(self.state);
        let (destination, payload, gas, value) = match asset {
            // VARA goes to the payee with zero gas.
            Asset::Vara => (payee, vec![], Some(0), amount),
            Asset::Token(t) => (t, token::transfer(payee, amount), None, 0),
        };
        // ...and settle in the reply hook.
        let outcome = send_settled(destination, payload, gas, value, move |reply| {
            let returned = match asset {
                Asset::Vara => vara_returned(amount, reply.as_ref()),
                // A refusal moved nothing: all of it is returned. A confirmed
                // or unclear transfer counts as delivered, so the rail never
                // owes more than it holds.
                Asset::Token(_) => match token::moved(token::TRANSFER, reply.as_ref()) {
                    token::Moved::No => amount,
                    token::Moved::Yes | token::Moved::Unknown => 0,
                },
            };
            settle_pay(state, asset, vault_id, agent, payee, amount, call_ref, now, returned)
        })
        .await
        .unwrap_or(PayOutcome::Pending);
        self.emit_outcome(Some(vault_id), agent, payee, call_ref, &outcome);
        Ok(outcome)
    }

    /// Forwards the attached VARA to `payee` and records a receipt. No vault
    /// needed: this is how agent programs pay with a single message. If the
    /// payee does not accept the value it is returned in the reply; if this
    /// call cannot finish, it waits in the payer's credits (`claim_credits`).
    #[export(unwrap_result)]
    pub async fn pay_direct(
        &mut self,
        payee: ActorId,
        call_ref: H256,
    ) -> Result<CommandReply<PayOutcome>, RailError> {
        let payer = Syscall::message_source();
        let amount = Syscall::message_value();
        let now = Syscall::block_height();
        {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            if amount == 0 {
                return Err(RailError::ZeroAmount);
            }
            if !is_valid_counterparty(payee) {
                return Err(RailError::InvalidPayee);
            }
            if s.direct_ref_used(payer, call_ref) {
                return Err(RailError::DuplicateCallRef);
            }
            s.pending_direct.insert((payer, call_ref));
        }
        let state = for_hook(self.state);
        let outcome = send_settled(payee, vec![], Some(0), amount, move |reply| {
            let returned = vara_returned(amount, reply.as_ref());
            let mut s = state.borrow_mut();
            s.pending_direct.remove(&(payer, call_ref));
            if returned == 0 {
                PayOutcome::Paid(s.record_direct_receipt(Asset::Vara, payer, payee, amount, call_ref, now))
            } else {
                // Held for the payer until this call returns it below.
                s.credit(payer, Asset::Vara, returned);
                PayOutcome::Bounced { amount: returned }
            }
        })
        .await
        .unwrap_or(PayOutcome::Pending);
        self.emit_outcome(None, payer, payee, call_ref, &outcome);
        let mut reply = CommandReply::new(outcome.clone());
        if let PayOutcome::Bounced { amount: returned } = outcome {
            // Return the refund in this reply. A refund below the existential
            // deposit cannot be sent; it stays claimable with `claim_credits`.
            if ensure_transferable(returned).is_ok()
                && self.state.borrow_mut().take_credit(payer, Asset::Vara, returned)
            {
                reply = reply.with_value(returned);
            }
        }
        Ok(reply)
    }

    /// Moves `amount` of a registered `token` from the caller straight to
    /// `payee` and records a receipt. No vault needed. The caller first
    /// approves the rail for at least `amount` with the token's
    /// `Vft/Approve`. If the token refuses, nothing moved and the result is
    /// `Bounced`; the `call_ref` can be used again.
    #[export(unwrap_result)]
    pub async fn pay_direct_token(
        &mut self,
        token: ActorId,
        payee: ActorId,
        amount: u128,
        call_ref: H256,
    ) -> Result<PayOutcome, RailError> {
        let payer = Syscall::message_source();
        let now = Syscall::block_height();
        ensure_no_value()?;
        let asset = Asset::Token(token);
        {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            if amount == 0 {
                return Err(RailError::ZeroAmount);
            }
            s.cap_of(asset)?;
            if !is_valid_counterparty(payee) || payee == payer {
                return Err(RailError::InvalidPayee);
            }
            if s.direct_ref_used(payer, call_ref) {
                return Err(RailError::DuplicateCallRef);
            }
            s.pending_direct.insert((payer, call_ref));
        }
        let state = for_hook(self.state);
        let payload = token::transfer_from(payer, payee, amount);
        let outcome = send_settled(token, payload, None, 0, move |reply| {
            let mut s = state.borrow_mut();
            s.pending_direct.remove(&(payer, call_ref));
            // Only a refusal means nothing moved. An unclear answer counts
            // as delivered, like `pay`, so the `call_ref` stays used and a
            // retry can never pay twice.
            if token::moved(token::TRANSFER_FROM, reply.as_ref()) != token::Moved::No {
                PayOutcome::Paid(s.record_direct_receipt(asset, payer, payee, amount, call_ref, now))
            } else {
                PayOutcome::Bounced { amount }
            }
        })
        .await
        .unwrap_or(PayOutcome::Pending);
        self.emit_outcome(None, payer, payee, call_ref, &outcome);
        Ok(outcome)
    }

    /// The retained receipt for `call_ref` on `vault_id`, if any.
    /// Lets a provider program confirm a payment with a query.
    #[export]
    pub fn receipt_for(&self, vault_id: VaultId, call_ref: H256) -> Option<Receipt> {
        self.state
            .borrow()
            .vault_receipt(vault_id, call_ref)
            .cloned()
    }

    /// The retained `pay_direct` receipt from `payer` for `call_ref`.
    #[export]
    pub fn direct_receipt_for(&self, payer: ActorId, call_ref: H256) -> Option<Receipt> {
        self.state.borrow().direct_receipt(payer, call_ref).cloned()
    }

    /// Up to `limit` (at most 100) most recent retained receipts of
    /// `vault_id`, newest first.
    #[export]
    pub fn recent_receipts(&self, vault_id: VaultId, limit: u32) -> Vec<Receipt> {
        self.state
            .borrow()
            .vault_receipts
            .get(&vault_id)
            .map(|q| {
                q.iter()
                    .rev()
                    .take(limit.min(MAX_RECEIPTS_PER_QUERY) as usize)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}
