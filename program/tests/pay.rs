//! Pay service: every check of `pay` in order, receipts, replay protection,
//! `pay_direct`, and self-custody rule 7 (payees are paid directly).

mod common;

use common::*;
use sails_rs::{futures::StreamExt as _, prelude::*};
use uzoza_rail_client::{
    UzozaRailClient as _,
    admin::Admin as _,
    mandate::{Mandate as _, MandateTerms},
    pay::{Pay as _, RailError, ReceiptKind, events::PayEvents},
    vault::Vault as _,
};

const PER_PAYMENT: u128 = 5 * VARA;
const PERIOD_CAP: u128 = 12 * VARA;
const PERIOD_BLOCKS: u32 = 50;

/// A vault funded with `funds`, and a mandate for AGENT paying PAYEE only.
async fn setup(funds: u128) -> (Ctx, u64) {
    let ctx = Ctx::new().await;
    let id = ctx
        .as_(OWNER)
        .vault()
        .create_vault()
        .with_value(funds)
        .await
        .unwrap()
        .unwrap();
    let terms = MandateTerms {
        per_payment_cap: PER_PAYMENT,
        period_cap: PERIOD_CAP,
        period_blocks: PERIOD_BLOCKS,
        expires_at: ctx.block() + 500,
        payees: vec![PAYEE.into()],
    };
    ctx.as_(OWNER)
        .mandate()
        .grant(id, AGENT.into(), terms)
        .await
        .unwrap()
        .unwrap();
    (ctx, id)
}

#[tokio::test]
async fn agent_pays_whitelisted_payee_directly() {
    let (ctx, id) = setup(100 * VARA).await;
    let mut pay = ctx.as_(AGENT).pay();
    let mut events = pay.listen().await.unwrap();
    let payee_before = ctx.balance(PAYEE);

    let receipt = pay
        .pay(id, PAYEE.into(), 3 * VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();

    // Rule 7: the payee holds the value as soon as the call completes.
    assert_eq!(ctx.balance(PAYEE) - payee_before, 3 * VARA);
    assert_eq!(ctx.program_balance(), 97 * VARA);

    assert_eq!(receipt.kind, ReceiptKind::Pay);
    assert_eq!(receipt.vault_id, Some(id));
    assert_eq!(receipt.agent, AGENT.into());
    assert_eq!(receipt.payee, PAYEE.into());
    assert_eq!(receipt.amount, 3 * VARA);
    assert_eq!(receipt.call_ref, call_ref(1));

    let (from, PayEvents::Paid(evt)) = events.next().await.unwrap();
    assert_eq!(from, ctx.program_id);
    assert_eq!(evt, receipt);

    // A provider can confirm the payment with a query.
    assert_eq!(
        pay.receipt_for(id, call_ref(1)).await.unwrap(),
        Some(receipt.clone())
    );
    assert_eq!(
        pay.receipt(receipt.id).await.unwrap(),
        Some(receipt.clone())
    );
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
}

#[tokio::test]
async fn pay_to_fresh_account_at_existential_deposit() {
    // PAYEE_2 has never held funds. Exactly ED arrives and creates it.
    let (ctx, id) = setup(100 * VARA).await;
    let terms = MandateTerms {
        per_payment_cap: PER_PAYMENT,
        period_cap: PERIOD_CAP,
        period_blocks: PERIOD_BLOCKS,
        expires_at: ctx.block() + 500,
        payees: vec![PAYEE_2.into()],
    };
    ctx.as_(OWNER)
        .mandate()
        .grant(id, AGENT.into(), terms)
        .await
        .unwrap()
        .unwrap();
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
    let res = ctx
        .as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), ED - 1, call_ref(1))
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::BelowExistentialDeposit));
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

    // Expired.
    ctx.skip_blocks(501);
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
    assert_eq!(ctx.program_balance(), 100 * VARA);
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
    // The failed attempt did not eat into the period budget.
    let status = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.remaining_in_period, PERIOD_CAP);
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
    assert_eq!(ctx.program_balance(), 99 * VARA);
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
    let receipt = pay
        .pay_direct(PAYEE.into(), call_ref(1))
        .with_value(2 * VARA)
        .await
        .unwrap()
        .unwrap();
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
    let owed = ctx.as_(ADMIN).admin().total_owed().await.unwrap();
    assert_eq!(owed, ctx.program_balance());
    assert_eq!(owed, 94 * VARA);
}
