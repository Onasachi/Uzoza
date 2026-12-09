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

#[service(events = PayEvents)]
impl PayService<'_> {
    /// Pays `amount` from `vault_id` to `payee`, signed by an agent key
    /// holding a mandate on the vault.
    ///
    /// Errors are returned before any value moves. Once sent, the call
    /// returns `Paid` with the receipt, or `Bounced` if the payee did not
    /// accept the value, in which case everything is credited back.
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
        // 8. Debit state first, then send the value...
        let asset = authorize_and_debit(
            &mut self.state.borrow_mut(),
            agent,
            vault_id,
            payee,
            amount,
            call_ref,
            now,
        )?;
        let returned = match asset {
            Asset::Vara => transfer(payee, amount).await,
            // A refused token transfer moved nothing: all of it is "returned".
            // A confirmed or unclear one counts as delivered, so the rail
            // never owes more than it holds.
            Asset::Token(t) => match token::transfer(t, payee, amount).await {
                token::Moved::No => amount,
                token::Moved::Yes | token::Moved::Unknown => 0,
            },
        };

        // ...then settle. No error may be returned from here on.
        let outcome = {
            let mut s = self.state.borrow_mut();
            s.pending_refs.remove(&(vault_id, call_ref));
            // A vault with value in flight cannot be closed.
            let vault = s
                .vaults
                .get_mut(&vault_id)
                .expect("vault with a payment in flight exists");
            vault.in_flight -= amount;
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
                vault.balance += returned;
                if let Some(m) = s.mandates.get_mut(&(vault_id, agent)) {
                    m.refund(returned, now);
                }
                PayOutcome::Bounced { amount: returned }
            }
        };
        let event = match &outcome {
            PayOutcome::Paid(receipt) => PayEvents::Paid(receipt.clone()),
            PayOutcome::Bounced { amount } => PayEvents::Bounced {
                vault_id: Some(vault_id),
                agent,
                payee,
                amount: *amount,
                call_ref,
            },
        };
        self.emit_event(event).expect("emit");
        Ok(outcome)
    }

    /// Forwards the attached VARA to `payee` and records a receipt. No vault
    /// needed: this is how agent programs pay with a single message. If the
    /// payee does not accept the value it is returned in the reply.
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
        let returned = transfer(payee, amount).await;

        // No error may be returned from here on.
        let mut s = self.state.borrow_mut();
        s.pending_direct.remove(&(payer, call_ref));
        if returned == 0 {
            let receipt = s.record_direct_receipt(Asset::Vara, payer, payee, amount, call_ref, now);
            drop(s);
            self.emit_event(PayEvents::Paid(receipt.clone()))
                .expect("emit");
            Ok(CommandReply::new(PayOutcome::Paid(receipt)))
        } else {
            drop(s);
            self.emit_event(PayEvents::Bounced {
                vault_id: None,
                agent: payer,
                payee,
                amount: returned,
                call_ref,
            })
            .expect("emit");
            let reply = CommandReply::new(PayOutcome::Bounced { amount: returned });
            // A refund below the existential deposit cannot be sent; it can
            // only arise from a partial bounce, which Vara does not produce.
            if ensure_transferable(returned).is_ok() {
                Ok(reply.with_value(returned))
            } else {
                Ok(reply)
            }
        }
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
        let moved = token::transfer_from(token, payer, payee, amount).await;

        // No error may be returned from here on.
        let mut s = self.state.borrow_mut();
        s.pending_direct.remove(&(payer, call_ref));
        // Only a refusal means nothing moved. An unclear answer counts as
        // delivered, like `pay`, so the `call_ref` stays used and a retry
        // can never pay twice.
        if moved != token::Moved::No {
            let receipt = s.record_direct_receipt(asset, payer, payee, amount, call_ref, now);
            drop(s);
            self.emit_event(PayEvents::Paid(receipt.clone())).expect("emit");
            Ok(PayOutcome::Paid(receipt))
        } else {
            drop(s);
            self.emit_event(PayEvents::Bounced {
                vault_id: None,
                agent: payer,
                payee,
                amount,
                call_ref,
            })
            .expect("emit");
            Ok(PayOutcome::Bounced { amount })
        }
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
