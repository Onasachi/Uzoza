//! Calls with too little gas must never leave the books wrong.
//!
//! The code after an `await` runs on whatever gas the caller has left. If
//! it ran out after sending, Gear would revert only that part, and anything
//! marked in flight or pending before the `await` would stay that way for
//! good. The rail therefore settles every send in its reply hook, on gas
//! reserved when the message is sent (`send_settled`).
//!
//! Each test sweeps one money-moving call over falling gas limits, so some
//! attempts succeed, some fail before sending, and some run out of gas right
//! after sending. After every attempt: nothing is left in flight or pending,
//! the rail holds exactly what it owes in VARA and in the token, and payees
//! received exactly what the receipts say.

mod common;

use common::*;
use sails_rs::prelude::*;
use uzoza_rail_client::{
    UzozaRailClient as _,
    mandate::MandateTerms,
    pay::Pay as _,
    tab::{Asset as TabAsset, Tab as _},
    vault::Vault as _,
};

/// Gas limits from 40 billion down by 10% a step to about 1.5 billion.
fn gas_limits() -> Vec<u64> {
    let mut g = 40_000_000_000u64;
    let mut out = vec![];
    while g > 1_500_000_000 {
        out.push(g);
        g = g * 9 / 10;
    }
    out
}

fn wide_terms(ctx: &Ctx, payees: &[ActorId], unit: u128) -> MandateTerms {
    MandateTerms {
        per_payment_cap: 5 * unit,
        period_cap: 10_000 * unit,
        period_blocks: 100_000,
        lifetime_cap: 10_000 * unit,
        expires_at: ctx.block() + 100_000,
        payees: payees.to_vec(),
    }
}

/// Lets any waiting message and late reply finish.
fn settle_queue(ctx: &Ctx) {
    ctx.skip_blocks(3);
}

async fn assert_books(ctx: &Ctx, vaults: &[u64], step: &str) {
    for id in vaults {
        if let Some(v) = ctx.as_(STRANGER).vault().vault(*id).query().unwrap() {
            assert_eq!((v.in_flight, v.pending_in), (0, 0), "{step}: vault {id} stuck: {v:?}");
        }
    }
    ctx.assert_solvent().await;
    ctx.assert_token_solvent().await;
}

/// Sum of the amounts of the vault's retained receipts to `payee`.
async fn receipted(ctx: &Ctx, vault_id: u64, payee: ActorId) -> u128 {
    ctx.as_(STRANGER)
        .pay()
        .recent_receipts(vault_id, 100)
        .query()
        .unwrap()
        .iter()
        .filter(|r| r.payee == payee)
        .map(|r| r.amount)
        .sum()
}

#[tokio::test]
async fn vara_pay_under_gas_pressure() {
    let ctx = Ctx::with_token().await;
    let id = ctx.vault_for(OWNER, 500 * VARA).await;
    ctx.grant(id, AGENT, wide_terms(&ctx, &[PAYEE.into()], VARA)).await;
    let before = ctx.balance(PAYEE);
    for (n, gas) in gas_limits().into_iter().enumerate() {
        let _ = ctx
            .as_(AGENT)
            .pay()
            .pay(id, PAYEE.into(), VARA, call_ref(n as u64))
            .with_gas_limit(gas)
            .await;
        settle_queue(&ctx);
        assert_books(&ctx, &[id], &format!("vara pay at {gas}")).await;
        assert_eq!(ctx.balance(PAYEE) - before, receipted(&ctx, id, PAYEE.into()).await);
    }
}

#[tokio::test]
async fn token_pay_under_gas_pressure() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 500 * USDT).await;
    ctx.grant(id, AGENT, wide_terms(&ctx, &[PAYEE.into()], USDT)).await;
    for (n, gas) in gas_limits().into_iter().enumerate() {
        let _ = ctx
            .as_(AGENT)
            .pay()
            .pay(id, PAYEE.into(), USDT, call_ref(n as u64))
            .with_gas_limit(gas)
            .await;
        settle_queue(&ctx);
        assert_books(&ctx, &[id], &format!("token pay at {gas}")).await;
        assert_eq!(ctx.token_balance(PAYEE), receipted(&ctx, id, PAYEE.into()).await);
    }
    // The vault can still be closed: nothing is stuck.
    let tokens_left = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap().balance;
    ctx.as_(OWNER).vault().close_token_vault(id).await.unwrap().unwrap();
    assert_eq!(ctx.token_balance(OWNER), tokens_left);
}

#[tokio::test]
async fn token_deposit_under_gas_pressure() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, USDT).await;
    ctx.mint(OWNER, 1_000 * USDT);
    ctx.approve(OWNER, 1_000 * USDT);
    for gas in gas_limits() {
        let _ = ctx
            .as_(OWNER)
            .vault()
            .deposit_token(id, USDT)
            .with_gas_limit(gas)
            .await;
        settle_queue(&ctx);
        assert_books(&ctx, &[id], &format!("deposit at {gas}")).await;
        // Whatever reached the rail is credited to the vault.
        let v = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
        assert_eq!(v.balance, ctx.token_balance(ctx.program_id));
    }
}

#[tokio::test]
async fn token_withdraw_and_close_under_gas_pressure() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 1_000 * USDT).await;
    for gas in gas_limits() {
        let _ = ctx
            .as_(OWNER)
            .vault()
            .withdraw_token(id, USDT)
            .with_gas_limit(gas)
            .await;
        settle_queue(&ctx);
        assert_books(&ctx, &[id], &format!("withdraw at {gas}")).await;
        let v = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
        assert_eq!(v.balance + ctx.token_balance(OWNER), 1_000 * USDT);
    }
    for gas in gas_limits() {
        let _ = ctx
            .as_(OWNER)
            .vault()
            .close_token_vault(id)
            .with_gas_limit(gas)
            .await;
        settle_queue(&ctx);
        assert_books(&ctx, &[id], &format!("close at {gas}")).await;
        let left = ctx
            .as_(OWNER)
            .vault()
            .vault(id)
            .await
            .unwrap()
            .map_or(0, |v| v.balance);
        assert_eq!(left + ctx.token_balance(OWNER), 1_000 * USDT);
    }
    assert_eq!(ctx.as_(OWNER).vault().vault(id).await.unwrap(), None, "closed in the end");
}

#[tokio::test]
async fn token_credit_claims_under_gas_pressure() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 1_000 * USDT).await;
    let tab_id = ctx
        .as_(OWNER)
        .tab()
        .open_tab(id, PROVIDER.into(), 500 * USDT, USDT, ctx.block() + 10_000)
        .await
        .unwrap()
        .unwrap();
    let mut drawn = 0;
    for (n, gas) in gas_limits().into_iter().enumerate() {
        ctx.as_(PROVIDER)
            .tab()
            .draw(tab_id, USDT, call_ref(n as u64))
            .await
            .unwrap()
            .unwrap();
        drawn += USDT;
        let _ = ctx
            .as_(PROVIDER)
            .tab()
            .claim_token_credits(TOKEN.into())
            .with_gas_limit(gas)
            .await;
        settle_queue(&ctx);
        assert_books(&ctx, &[id], &format!("claim at {gas}")).await;
        let credits = ctx
            .as_(PROVIDER)
            .tab()
            .credits_of(PROVIDER.into(), TabAsset::Token(TOKEN.into()))
            .await
            .unwrap();
        // Every drawn unit is either claimed or still claimable.
        assert_eq!(credits + ctx.token_balance(PROVIDER), drawn);
    }
}

#[tokio::test]
async fn direct_payments_under_gas_pressure() {
    let ctx = Ctx::with_token().await;
    // A program payee makes every VARA payment bounce, exercising refunds.
    let program_payee = ctx.deploy_program_payee(b"payee").await;
    ctx.mint(STRANGER, 1_000 * USDT);
    ctx.approve(STRANGER, 1_000 * USDT);
    for (n, gas) in gas_limits().into_iter().enumerate() {
        let _ = ctx
            .as_(STRANGER)
            .pay()
            .pay_direct(program_payee, call_ref(n as u64))
            .with_value(2 * VARA)
            .with_gas_limit(gas)
            .await;
        let _ = ctx
            .as_(STRANGER)
            .pay()
            .pay_direct_token(TOKEN.into(), PAYEE.into(), USDT, call_ref(1_000 + n as u64))
            .with_gas_limit(gas)
            .await;
        settle_queue(&ctx);
        assert_books(&ctx, &[], &format!("direct at {gas}")).await;
        // Exact VARA solvency (in assert_books) means bounced VARA never
        // sits in the rail unowed: it is back with the payer, or it is the
        // payer's claimable credit.
    }
    // Every token receipt matches a real transfer.
    let receipts: u128 = (0..gas_limits().len() as u64)
        .filter_map(|n| {
            ctx.as_(STRANGER)
                .pay()
                .direct_receipt_for(STRANGER.into(), call_ref(1_000 + n))
                .query()
                .unwrap()
        })
        .map(|r| r.amount)
        .sum();
    assert_eq!(ctx.token_balance(PAYEE), receipts);
}
