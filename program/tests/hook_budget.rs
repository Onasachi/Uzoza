//! Reply hooks run on a fixed gas budget (`REPLY_DEPOSIT`), so their work
//! must be bounded however much state has built up. Found in review: pruning
//! every expired direct receipt in one hook blew the budget after about 100
//! had expired, and since a failed hook is reverted, the backlog never
//! shrank and every later direct payment lost its receipt.

mod common;

use common::*;
use sails_rs::prelude::*;
use uzoza_rail_client::{
    UzozaRailClient as _,
    pay::{Pay as _, PayOutcome},
};

/// A day of blocks and a bit: every receipt recorded before is expired.
const PAST_RETENTION: u32 = 28_800 + 10;

#[tokio::test]
async fn direct_receipts_survive_a_large_expired_backlog() {
    let ctx = Ctx::new().await;
    let pay = || ctx.as_(STRANGER).pay();
    for n in 0..300u64 {
        let out = pay().pay_direct(PAYEE.into(), call_ref(n)).with_value(ED).await.unwrap().unwrap();
        assert!(matches!(out, PayOutcome::Paid(_)));
    }
    ctx.fast_forward(PAST_RETENTION);
    // Every later payment still gets its receipt, while the backlog drains
    // a few at a time.
    for n in 1_000..1_060u64 {
        let out = pay().pay_direct(PAYEE.into(), call_ref(n)).with_value(ED).await.unwrap().unwrap();
        let PayOutcome::Paid(receipt) = out else {
            std::panic!("payment {n}: {out:?}")
        };
        let stored = pay().direct_receipt_for(STRANGER.into(), call_ref(n)).await.unwrap();
        assert_eq!(stored, Some(receipt));
    }
    // 60 payments x 8 pruned each cleared the 300 expired receipts.
    assert_eq!(pay().direct_receipt_for(STRANGER.into(), call_ref(299)).await.unwrap(), None);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn vault_receipts_survive_a_full_expired_ring() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 1_000 * VARA).await;
    let mut terms = ctx.terms(&[PAYEE]);
    terms.period_cap = 1_000 * VARA;
    terms.expires_at = ctx.block() + 100_000;
    ctx.grant(id, AGENT, terms).await;
    for n in 0..MAX_RECEIPTS as u64 {
        ctx.as_(AGENT).pay().pay(id, PAYEE.into(), ED, call_ref(n)).await.unwrap().unwrap();
    }
    ctx.fast_forward(PAST_RETENTION);
    for n in 1_000..1_020u64 {
        let out = ctx.as_(AGENT).pay().pay(id, PAYEE.into(), ED, call_ref(n)).await.unwrap().unwrap();
        assert!(matches!(out, PayOutcome::Paid(_)), "payment {n}: {out:?}");
        assert!(ctx.as_(AGENT).pay().receipt_for(id, call_ref(n)).await.unwrap().is_some());
    }
    ctx.assert_solvent().await;
}

const MAX_RECEIPTS: usize = 128;

#[tokio::test]
async fn direct_receipts_are_found_when_vault_payments_interleave() {
    // Receipt ids are shared by vault and direct payments, so the direct
    // ring's ids have gaps. Found end to end: lookups assumed they did not.
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    ctx.grant(id, AGENT, ctx.terms(&[PAYEE])).await;
    for n in 0..10u64 {
        ctx.as_(AGENT).pay().pay(id, PAYEE.into(), ED, call_ref(500 + n)).await.unwrap().unwrap();
        let out = ctx
            .as_(STRANGER)
            .pay()
            .pay_direct(PAYEE.into(), call_ref(n))
            .with_value(ED)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(out, PayOutcome::Paid(_)));
    }
    for n in 0..10u64 {
        let r = ctx
            .as_(STRANGER)
            .pay()
            .direct_receipt_for(STRANGER.into(), call_ref(n))
            .await
            .unwrap();
        assert_eq!(r.map(|r| r.call_ref), Some(call_ref(n)), "direct receipt {n}");
    }
}
