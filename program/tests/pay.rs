//! Pay service: every check of `pay` in order, receipts, replay protection,
//! `pay_direct`, and self-custody rule 7 (payees are paid directly).

mod common;

use common::*;
use sails_rs::{futures::StreamExt as _, prelude::*};
use uzoza_rail_client::{
    UzozaRailClient as _,
    admin::Admin as _,
    mandate::{Mandate as _, MandateTerms},
    pay::{Pay as _, PayOutcome, RailError, Receipt, ReceiptKind, events::PayEvents},
    vault::Vault as _,
};

const PER_PAYMENT: u128 = 5 * VARA;
const PERIOD_CAP: u128 = 12 * VARA;
const PERIOD_BLOCKS: u32 = 50;
const LIFETIME_CAP: u128 = 30 * VARA;

fn terms(ctx: &Ctx, payees: &[u64]) -> MandateTerms {
    MandateTerms {
        per_payment_cap: PER_PAYMENT,
        period_cap: PERIOD_CAP,
        period_blocks: PERIOD_BLOCKS,
        lifetime_cap: LIFETIME_CAP,
        expires_at: ctx.block() + 500,
        payees: payees.iter().map(|p| ActorId::from(*p)).collect(),
    }
}

fn paid(outcome: PayOutcome) -> Receipt {
    match outcome {
        PayOutcome::Paid(receipt) => receipt,
        other => unreachable!("expected Paid, got {other:?}"),
    }
}

/// A vault funded with `funds`, and a mandate for AGENT paying PAYEE only.
async fn setup(funds: u128) -> (Ctx, u64) {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, funds).await;
    ctx.grant(id, AGENT, terms(&ctx, &[PAYEE])).await;
    (ctx, id)
}

#[tokio::test]
async fn agent_pays_whitelisted_payee_directly() {
    let (ctx, id) = setup(100 * VARA).await;
    let mut pay = ctx.as_(AGENT).pay();
    let mut events = pay.listen().await.unwrap();
    let payee_before = ctx.balance(PAYEE);

    let receipt = paid(
        pay.pay(id, PAYEE.into(), 3 * VARA, call_ref(1))
            .await
            .unwrap()
            .unwrap(),
    );

    // Rule 7: the payee holds the value as soon as the call completes.
    assert_eq!(ctx.balance(PAYEE) - payee_before, 3 * VARA);
    assert_eq!(ctx.program_balance(), 97 * VARA);

    assert_eq!(receipt.kind, ReceiptKind::Pay);
    assert_eq!(receipt.vault_id, Some(id));
    assert_eq!(receipt.tab_id, None);
    assert_eq!(receipt.agent, AGENT.into());
    assert_eq!(receipt.payee, PAYEE.into());
    assert_eq!(receipt.amount, 3 * VARA);
    assert_eq!(receipt.call_ref, call_ref(1));

    let (from, evt) = events.next().await.unwrap();
    assert_eq!(from, ctx.program_id);
    assert_eq!(evt, PayEvents::Paid(receipt.clone()));

    // A provider can confirm the payment with a query.
    assert_eq!(
        pay.receipt_for(id, call_ref(1)).await.unwrap(),
        Some(receipt.clone())
    );
    assert_eq!(pay.receipt_for(id, call_ref(2)).await.unwrap(), None);
    assert_eq!(pay.recent_receipts(id, 10).await.unwrap(), vec![receipt]);

    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 97 * VARA);
    let status = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.remaining_in_period, PERIOD_CAP - 3 * VARA);
    assert_eq!(status.remaining_lifetime, LIFETIME_CAP - 3 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn pay_to_fresh_account_at_existential_deposit() {
    // PAYEE_2 has never held funds. Exactly ED arrives and creates it.
    let (ctx, id) = setup(100 * VARA).await;
    ctx.grant(id, AGENT, terms(&ctx, &[PAYEE_2])).await;
    assert_eq!(ctx.balance(PAYEE_2), 0);
    ctx.as_(AGENT)
        .pay()
        .pay(id, PAYEE_2.into(), ED, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ctx.balance(PAYEE_2), ED);
}

#[tokio::test]
async fn pay_below_existential_deposit_rejected() {
    let (ctx, id) = setup(100 * VARA).await;
    let mut pay = ctx.as_(AGENT).pay();
    for amount in [1, ED / 2, ED - 1] {
        let res = pay
            .pay(id, PAYEE.into(), amount, call_ref(1))
            .await
            .unwrap();
        assert_eq!(res, Err(RailError::BelowExistentialDeposit), "{amount}");
    }
    assert_eq!(
        pay.pay(id, PAYEE.into(), 0, call_ref(1)).await.unwrap(),
        Err(RailError::ZeroAmount)
    );
    assert_eq!(ctx.program_balance(), 100 * VARA);
}

#[tokio::test]
async fn check_1_paused() {
    let (ctx, id) = setup(100 * VARA).await;
    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    let res = ctx
        .as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::Paused));
    // Unpausing restores payments.
    ctx.as_(ADMIN).admin().unpause().await.unwrap().unwrap();
    ctx.as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn check_2_no_mandate_or_revoked_or_expired() {
    let (ctx, id) = setup(100 * VARA).await;
    // A key with no mandate.
    let res = ctx
        .as_(STRANGER)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::MandateNotFound));

    // The vault owner is not an agent either.
    let res = ctx
        .as_(OWNER)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::MandateNotFound));

    // A mandate on another vault does not carry over.
    let other = ctx.vault_for(OWNER_2, 10 * VARA).await;
    let res = ctx
        .as_(AGENT)
        .pay()
        .pay(other, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::MandateNotFound));

    // Expired: the last valid block is expires_at - 1.
    ctx.skip_blocks(500);
    let res = ctx
        .as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::MandateExpired));

    // Revoked.
    ctx.as_(OWNER)
        .mandate()
        .revoke(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    let res = ctx
        .as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(2))
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::MandateNotFound));
    assert_eq!(ctx.program_balance(), 110 * VARA);
}

#[tokio::test]
async fn check_2_expiry_boundary() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    let mut t = terms(&ctx, &[PAYEE]);
    // Each gtest call runs in the next block, so the pay below lands at
    // block + 1 == expires_at - 1: the last block the key works.
    t.expires_at = ctx.block() + 3;
    ctx.grant(id, AGENT, t).await;
    let mut pay = ctx.as_(AGENT).pay();
    pay.pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        pay.pay(id, PAYEE.into(), VARA, call_ref(2)).await.unwrap(),
        Err(RailError::MandateExpired)
    );
}

#[tokio::test]
async fn check_3_payee_not_whitelisted() {
    let (ctx, id) = setup(100 * VARA).await;
    for payee in [STRANGER, AGENT, OWNER] {
        let res = ctx
            .as_(AGENT)
            .pay()
            .pay(id, payee.into(), VARA, call_ref(1))
            .await
            .unwrap();
        assert_eq!(res, Err(RailError::PayeeNotAllowed), "payee {payee}");
    }
    let res = ctx
        .as_(AGENT)
        .pay()
        .pay(id, ctx.program_id, VARA, call_ref(1))
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::PayeeNotAllowed));
}

#[tokio::test]
async fn check_4_per_payment_cap() {
    let (ctx, id) = setup(100 * VARA).await;
    let mut pay = ctx.as_(AGENT).pay();
    assert_eq!(
        pay.pay(id, PAYEE.into(), PER_PAYMENT + 1, call_ref(1))
            .await
            .unwrap(),
        Err(RailError::PerPaymentCapExceeded)
    );
    pay.pay(id, PAYEE.into(), PER_PAYMENT, call_ref(2))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn check_5_period_budget_and_rollover() {
    let (ctx, id) = setup(100 * VARA).await;
    let mut pay = ctx.as_(AGENT).pay();
    // 5 + 5 = 10 of 12.
    pay.pay(id, PAYEE.into(), 5 * VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    pay.pay(id, PAYEE.into(), 5 * VARA, call_ref(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        pay.pay(id, PAYEE.into(), 3 * VARA, call_ref(3))
            .await
            .unwrap(),
        Err(RailError::PeriodBudgetExceeded)
    );
    pay.pay(id, PAYEE.into(), 2 * VARA, call_ref(4))
        .await
        .unwrap()
        .unwrap();

    // Next period: budget is back.
    ctx.skip_blocks(PERIOD_BLOCKS);
    pay.pay(id, PAYEE.into(), 5 * VARA, call_ref(5))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ctx.program_balance(), 83 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn check_5_lifetime_cap_spans_periods() {
    let (ctx, id) = setup(100 * VARA).await;
    let mut pay = ctx.as_(AGENT).pay();
    let mut n = 0;
    let mut spent = 0;
    // 12 per period, 30 for life: periods of 12, 12, then only 6 more.
    for _ in 0..4 {
        loop {
            n += 1;
            match pay
                .pay(id, PAYEE.into(), 3 * VARA, call_ref(n))
                .await
                .unwrap()
            {
                Ok(_) => spent += 3 * VARA,
                Err(RailError::PeriodBudgetExceeded) => break,
                Err(RailError::LifetimeCapExceeded) => break,
                Err(e) => unreachable!("unexpected {e:?}"),
            }
        }
        ctx.skip_blocks(PERIOD_BLOCKS);
    }
    assert_eq!(spent, LIFETIME_CAP);
    assert_eq!(
        pay.pay(id, PAYEE.into(), 3 * VARA, call_ref(999))
            .await
            .unwrap(),
        Err(RailError::LifetimeCapExceeded)
    );
    let status = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.remaining_lifetime, 0);
    assert_eq!(status.remaining_in_period, 0);
    // Re-granting is the owner's explicit decision to allow more.
    ctx.grant(id, AGENT, terms(&ctx, &[PAYEE])).await;
    pay.pay(id, PAYEE.into(), 3 * VARA, call_ref(1_000))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn check_6_vault_balance() {
    let (ctx, id) = setup(4 * VARA).await;
    let res = ctx
        .as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), 5 * VARA, call_ref(1))
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::InsufficientBalance));
    // The failed attempt did not eat into the budgets.
    let status = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.remaining_in_period, PERIOD_CAP);
    assert_eq!(status.remaining_lifetime, LIFETIME_CAP);
}

#[tokio::test]
async fn check_7_call_ref_replay() {
    let (ctx, id) = setup(100 * VARA).await;
    let mut pay = ctx.as_(AGENT).pay();
    pay.pay(id, PAYEE.into(), VARA, call_ref(7))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        pay.pay(id, PAYEE.into(), VARA, call_ref(7)).await.unwrap(),
        Err(RailError::DuplicateCallRef)
    );
    // A different agent on the same vault cannot reuse it either.
    ctx.grant(id, AGENT_2, terms(&ctx, &[PAYEE])).await;
    assert_eq!(
        ctx.as_(AGENT_2)
            .pay()
            .pay(id, PAYEE.into(), VARA, call_ref(7))
            .await
            .unwrap(),
        Err(RailError::DuplicateCallRef)
    );
    // The same call_ref on another vault is a different payment.
    let other = ctx.vault_for(OWNER, 10 * VARA).await;
    ctx.grant(other, AGENT, terms(&ctx, &[PAYEE])).await;
    pay.pay(other, PAYEE.into(), VARA, call_ref(7))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ctx.program_balance(), 108 * VARA);
}

#[tokio::test]
async fn call_ref_is_reusable_after_the_retention_window() {
    let (ctx, id) = setup(100 * VARA).await;
    let mut pay = ctx.as_(AGENT).pay();
    // A mandate long enough to outlive the window.
    let mut t = terms(&ctx, &[PAYEE]);
    t.expires_at = ctx.block() + 40_000;
    ctx.grant(id, AGENT, t).await;
    pay.pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    ctx.fast_forward(28_801);
    // The old receipt is pruned on the next payment, so the ref is free again.
    pay.pay(id, PAYEE.into(), VARA, call_ref(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pay.receipt_for(id, call_ref(1)).await.unwrap(), None);
    pay.pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn receipts_are_capped_per_vault_and_isolated() {
    let ctx = Ctx::new().await;
    let busy = ctx.vault_for(OWNER, 1_000 * VARA).await;
    let quiet = ctx.vault_for(OWNER, 10 * VARA).await;
    let mut t = terms(&ctx, &[PAYEE]);
    t.period_cap = 1_000 * VARA;
    t.lifetime_cap = 1_000 * VARA;
    ctx.grant(busy, AGENT, t.clone()).await;
    ctx.grant(quiet, AGENT, t).await;
    let mut pay = ctx.as_(AGENT).pay();

    let quiet_receipt = paid(
        pay.pay(quiet, PAYEE.into(), VARA, call_ref(1))
            .await
            .unwrap()
            .unwrap(),
    );
    let max = ctx
        .as_(OWNER)
        .admin()
        .config()
        .await
        .unwrap()
        .max_receipts_per_vault as u64;
    for n in 0..max + 2 {
        pay.pay(busy, PAYEE.into(), ED, call_ref(10_000 + n))
            .await
            .unwrap()
            .unwrap();
    }
    // The busy vault keeps only its newest receipts...
    assert_eq!(pay.receipt_for(busy, call_ref(10_000)).await.unwrap(), None);
    assert!(
        pay.receipt_for(busy, call_ref(10_000 + max + 1))
            .await
            .unwrap()
            .is_some()
    );
    let recent = pay.recent_receipts(busy, 1_000).await.unwrap();
    assert_eq!(recent.len(), 100, "a query returns at most 100");
    // ...and never pushes out another vault's receipts.
    assert_eq!(
        pay.receipt_for(quiet, call_ref(1)).await.unwrap(),
        Some(quiet_receipt)
    );
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn pay_rejects_attached_value() {
    let (ctx, id) = setup(100 * VARA).await;
    let res = ctx
        .as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(1))
        .with_value(VARA)
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::UnexpectedValue));
    assert_eq!(ctx.program_balance(), 100 * VARA);
}

/// A stolen agent key can spend at most the remaining period budget, only
/// to whitelisted payees, until the owner revokes it.
#[tokio::test]
async fn stolen_key_damage_is_bounded() {
    let (ctx, id) = setup(1_000 * VARA).await;
    let mut thief = ctx.as_(AGENT).pay();
    let mut spent = 0;
    for n in 0..10 {
        if thief
            .pay(id, PAYEE.into(), PER_PAYMENT, call_ref(n))
            .await
            .unwrap()
            .is_ok()
        {
            spent += PER_PAYMENT;
        }
        // It cannot redirect funds to itself or a stranger.
        for target in [AGENT, STRANGER] {
            assert_eq!(
                thief
                    .pay(id, target.into(), VARA, call_ref(100 + n))
                    .await
                    .unwrap(),
                Err(RailError::PayeeNotAllowed)
            );
        }
    }
    assert!(spent <= PERIOD_CAP);
    ctx.as_(OWNER)
        .mandate()
        .revoke(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    ctx.skip_blocks(PERIOD_BLOCKS);
    assert_eq!(
        thief
            .pay(id, PAYEE.into(), VARA, call_ref(99))
            .await
            .unwrap(),
        Err(RailError::MandateNotFound)
    );
    assert_eq!(ctx.program_balance(), 1_000 * VARA - spent);
}

#[tokio::test]
async fn pay_direct_forwards_value() {
    let ctx = Ctx::new().await;
    let mut pay = ctx.as_(STRANGER).pay();
    let before = ctx.balance(PAYEE);
    let receipt = paid(
        pay.pay_direct(PAYEE.into(), call_ref(1))
            .with_value(2 * VARA)
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(ctx.balance(PAYEE) - before, 2 * VARA);
    assert_eq!(ctx.program_balance(), 0);
    assert_eq!(receipt.kind, ReceiptKind::Direct);
    assert_eq!(receipt.vault_id, None);
    assert_eq!(receipt.agent, STRANGER.into());
    assert_eq!(
        pay.direct_receipt_for(STRANGER.into(), call_ref(1))
            .await
            .unwrap(),
        Some(receipt)
    );

    // Replays are per payer.
    assert_eq!(
        pay.pay_direct(PAYEE.into(), call_ref(1))
            .with_value(2 * VARA)
            .await
            .unwrap(),
        Err(RailError::DuplicateCallRef)
    );
    ctx.as_(OWNER)
        .pay()
        .pay_direct(PAYEE.into(), call_ref(1))
        .with_value(2 * VARA)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        pay.pay_direct(PAYEE.into(), call_ref(2)).await.unwrap(),
        Err(RailError::ZeroAmount)
    );
    // Rejected calls hand the value back.
    assert_eq!(ctx.program_balance(), 0);
}

#[tokio::test]
async fn pay_direct_rejects_zero_and_rail_payees() {
    let ctx = Ctx::new().await;
    let mut pay = ctx.as_(STRANGER).pay();
    for bad in [ActorId::zero(), ctx.program_id] {
        assert_eq!(
            pay.pay_direct(bad, call_ref(1))
                .with_value(VARA)
                .await
                .unwrap(),
            Err(RailError::InvalidPayee)
        );
    }
    assert_eq!(ctx.program_balance(), 0);
}

#[tokio::test]
async fn pay_direct_refused_while_paused() {
    let ctx = Ctx::new().await;
    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    let res = ctx
        .as_(STRANGER)
        .pay()
        .pay_direct(PAYEE.into(), call_ref(1))
        .with_value(2 * VARA)
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::Paused));
    assert_eq!(ctx.program_balance(), 0);
}

#[tokio::test]
async fn total_owed_equals_program_balance_after_payments() {
    let (ctx, id) = setup(100 * VARA).await;
    let mut pay = ctx.as_(AGENT).pay();
    for n in 0..3 {
        pay.pay(id, PAYEE.into(), 2 * VARA, call_ref(n))
            .await
            .unwrap()
            .unwrap();
    }
    ctx.as_(STRANGER)
        .pay()
        .pay_direct(PAYEE.into(), call_ref(1))
        .with_value(VARA)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ctx.as_(ADMIN).admin().total_owed(uzoza_rail_client::admin::Asset::Vara).await.unwrap(),
        94 * VARA
    );
    ctx.assert_solvent().await;
}

// --- Bounced payments: value that a payee does not accept is credited back ---

#[tokio::test]
async fn pay_to_a_program_bounces_and_is_credited_back() {
    let ctx = Ctx::new().await;
    let program_payee = ctx.deploy_program_payee(b"payee").await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    let mut t = terms(&ctx, &[PAYEE]);
    t.payees.push(program_payee);
    ctx.grant(id, AGENT, t).await;
    let payee_before = ctx.env.system().balance_of(program_payee);

    let mut pay = ctx.as_(AGENT).pay();
    let mut events = pay.listen().await.unwrap();
    let outcome = pay
        .pay(id, program_payee, 4 * VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, PayOutcome::Bounced { amount: 4 * VARA });

    // The payee got nothing; the vault and the mandate budget are whole again.
    assert_eq!(ctx.env.system().balance_of(program_payee), payee_before);
    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 100 * VARA);
    assert_eq!(vault.in_flight, 0);
    let status = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.remaining_in_period, PERIOD_CAP);
    assert_eq!(status.remaining_lifetime, LIFETIME_CAP);
    // No receipt, a Bounced event, and the call_ref is free to use again.
    assert_eq!(pay.receipt_for(id, call_ref(1)).await.unwrap(), None);
    let (_, evt) = events.next().await.unwrap();
    assert_eq!(
        evt,
        PayEvents::Bounced {
            vault_id: Some(id),
            agent: AGENT.into(),
            payee: program_payee,
            amount: 4 * VARA,
            call_ref: call_ref(1),
        }
    );
    paid(
        pay.pay(id, PAYEE.into(), 4 * VARA, call_ref(1))
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(ctx.program_balance(), 96 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn pay_direct_to_a_program_is_refunded_to_the_payer() {
    let ctx = Ctx::new().await;
    let program_payee = ctx.deploy_program_payee(b"payee").await;
    let before = ctx.balance(STRANGER);
    let outcome = ctx
        .as_(STRANGER)
        .pay()
        .pay_direct(program_payee, call_ref(1))
        .with_value(7 * VARA)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome, PayOutcome::Bounced { amount: 7 * VARA });
    // Only gas was spent.
    let spent = before - ctx.balance(STRANGER);
    assert!(spent < VARA, "payer lost {spent}");
    assert_eq!(ctx.program_balance(), 0);
    // Nothing was recorded, so the call_ref can be used again.
    assert_eq!(
        ctx.as_(STRANGER)
            .pay()
            .direct_receipt_for(STRANGER.into(), call_ref(1))
            .await
            .unwrap(),
        None
    );
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn vault_cannot_close_while_a_payment_is_in_flight() {
    let (ctx, id) = setup(10 * VARA).await;
    // Queue the payment without waiting, then close in the same block: the
    // payment has left the vault but its delivery is not yet confirmed.
    let mut pending = ctx
        .as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), 2 * VARA, call_ref(1));
    pending.send_one_way().unwrap();
    let res = ctx.as_(OWNER).vault().close_vault(id).await.unwrap();
    assert_eq!(res, Err(uzoza_rail_client::vault::RailError::VaultNotEmpty));
    // Once delivery is confirmed the vault can close with what is left.
    ctx.skip_blocks(2);
    let info = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(info.in_flight, 0);
    assert_eq!(info.balance, 8 * VARA);
    assert_eq!(
        ctx.as_(OWNER).vault().close_vault(id).await.unwrap(),
        Ok(8 * VARA)
    );
    ctx.assert_solvent().await;
}
