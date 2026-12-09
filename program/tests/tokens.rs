//! Stablecoin vaults against the real bridged VFT code from Vara mainnet
//! (WUSDT / WUSDC, code id 0xe3dd0e57…06fa), spoken to in its Sails v1
//! format. After every scenario the rail's token debt must equal the token
//! balance the token program records for it.

mod common;

use common::*;
use sails_rs::prelude::*;
use uzoza_rail_client::{
    UzozaRailClient as _,
    admin::{Admin as _, Asset as AdminAsset, RailError as AdminError},
    mandate::Mandate as _,
    pay::{Asset as PayAsset, Pay as _, PayOutcome, RailError as PayError, ReceiptKind},
    tab::{Asset as TabAsset, ClaimOutcome, RailError as TabError, Tab as _},
    vault::{Asset as VaultAsset, RailError, TokenClose, TokenMove, Vault as _},
};

fn token() -> ActorId {
    TOKEN.into()
}

/// Mandate terms in token units, paying `payees`.
fn usdt_terms(ctx: &Ctx, payees: &[u64]) -> uzoza_rail_client::mandate::MandateTerms {
    uzoza_rail_client::mandate::MandateTerms {
        per_payment_cap: 5 * USDT,
        period_cap: 20 * USDT,
        period_blocks: 100,
        lifetime_cap: 100 * USDT,
        expires_at: ctx.block() + 1_000,
        payees: payees.iter().map(|p| ActorId::from(*p)).collect(),
    }
}

#[tokio::test]
async fn token_is_registered_and_deposits_move_real_tokens() {
    let ctx = Ctx::with_token().await;
    let cfg = ctx.as_(STRANGER).admin().config().await.unwrap();
    assert_eq!(cfg.tokens.len(), 1);
    assert_eq!(cfg.tokens[0].token, token());
    assert_eq!(cfg.tokens[0].vault_cap, TOKEN_CAP);

    let id = ctx.token_vault_for(OWNER, 100 * USDT).await;
    let v = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(v.asset, VaultAsset::Token(token()));
    assert_eq!(v.balance, 100 * USDT);
    assert_eq!(v.pending_in, 0);
    assert_eq!(ctx.token_balance(OWNER), 0);
    assert_eq!(ctx.token_balance(ctx.program_id), 100 * USDT);
    ctx.assert_token_solvent().await;
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn deposit_without_allowance_fails_cleanly() {
    let ctx = Ctx::with_token().await;
    let mut vault = ctx.as_(OWNER).vault();
    let id = vault.create_token_vault(token()).await.unwrap().unwrap();
    ctx.mint(OWNER, 50 * USDT);
    // No approval: the token refuses; nothing moves, nothing is credited.
    let out = vault.deposit_token(id, 10 * USDT).await.unwrap().unwrap();
    assert_eq!(out, TokenMove::Failed { balance: 0 });
    // Approved less than asked: refused too.
    ctx.approve(OWNER, 5 * USDT);
    let out = vault.deposit_token(id, 10 * USDT).await.unwrap().unwrap();
    assert_eq!(out, TokenMove::Failed { balance: 0 });
    // More than the owner holds: refused.
    ctx.approve(OWNER, 500 * USDT);
    let out = vault.deposit_token(id, 60 * USDT).await.unwrap().unwrap();
    assert_eq!(out, TokenMove::Failed { balance: 0 });
    let v = vault.vault(id).await.unwrap().unwrap();
    assert_eq!((v.balance, v.pending_in), (0, 0));
    assert_eq!(ctx.token_balance(OWNER), 50 * USDT);
    ctx.assert_token_solvent().await;
}

#[tokio::test]
async fn token_vault_rules_are_checked_before_anything_moves() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 10 * USDT).await;
    let mut vault = ctx.as_(OWNER).vault();
    // Cap: what the vault holds plus the new deposit.
    ctx.mint(OWNER, TOKEN_CAP);
    ctx.approve(OWNER, TOKEN_CAP);
    assert_eq!(
        vault.deposit_token(id, TOKEN_CAP - 10 * USDT + 1).await.unwrap(),
        Err(RailError::VaultCapExceeded)
    );
    assert_eq!(vault.deposit_token(id, 0).await.unwrap(), Err(RailError::ZeroAmount));
    // Owner only.
    assert_eq!(
        ctx.as_(STRANGER).vault().deposit_token(id, USDT).await.unwrap(),
        Err(RailError::NotVaultOwner)
    );
    assert_eq!(
        ctx.as_(STRANGER).vault().withdraw_token(id, USDT).await.unwrap(),
        Err(RailError::NotVaultOwner)
    );
    // VARA calls on a token vault, and token calls on a VARA vault.
    assert_eq!(
        vault.deposit(id).with_value(VARA).await.unwrap(),
        Err(RailError::WrongAsset)
    );
    assert_eq!(vault.withdraw(id, VARA).await.unwrap(), Err(RailError::WrongAsset));
    assert_eq!(vault.close_vault(id).await.unwrap(), Err(RailError::WrongAsset));
    let vara_id = ctx.vault_for(OWNER, 10 * VARA).await;
    assert_eq!(vault.deposit_token(vara_id, USDT).await.unwrap(), Err(RailError::WrongAsset));
    assert_eq!(vault.withdraw_token(vara_id, USDT).await.unwrap(), Err(RailError::WrongAsset));
    assert_eq!(vault.close_token_vault(vara_id).await.unwrap(), Err(RailError::WrongAsset));
    // Unregistered tokens.
    assert_eq!(
        vault.create_token_vault(STRANGER.into()).await.unwrap(),
        Err(RailError::TokenNotAllowed)
    );
    assert_eq!(
        vault.withdraw_token(id, 11 * USDT).await.unwrap(),
        Err(RailError::InsufficientBalance)
    );
    ctx.assert_token_solvent().await;
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn owner_withdraws_and_closes_a_token_vault() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 30 * USDT).await;
    let mut vault = ctx.as_(OWNER).vault();
    let out = vault.withdraw_token(id, 12 * USDT).await.unwrap().unwrap();
    assert_eq!(out, TokenMove::Done { balance: 18 * USDT });
    assert_eq!(ctx.token_balance(OWNER), 12 * USDT);
    ctx.assert_token_solvent().await;

    let out = vault.close_token_vault(id).await.unwrap().unwrap();
    assert_eq!(out, TokenClose::Closed { returned: 18 * USDT });
    assert_eq!(ctx.token_balance(OWNER), 30 * USDT);
    assert_eq!(vault.vault(id).await.unwrap(), None);
    ctx.assert_token_solvent().await;

    // An empty token vault closes without a transfer.
    let empty = vault.create_token_vault(token()).await.unwrap().unwrap();
    assert_eq!(
        vault.close_token_vault(empty).await.unwrap(),
        Ok(TokenClose::Closed { returned: 0 })
    );
}

#[tokio::test]
async fn agent_pays_in_tokens_with_no_existential_deposit_floor() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 50 * USDT).await;
    ctx.as_(OWNER)
        .mandate()
        .grant(id, AGENT.into(), usdt_terms(&ctx, &[PAYEE]))
        .await
        .unwrap()
        .unwrap();
    let mut pay = ctx.as_(AGENT).pay();
    // One millionth of a dollar: far below VARA's 1-VARA floor.
    let out = pay.pay(id, PAYEE.into(), 1, call_ref(1)).await.unwrap().unwrap();
    let PayOutcome::Paid(receipt) = out else {
        std::panic!("expected Paid, got {out:?}")
    };
    assert_eq!(receipt.asset, PayAsset::Token(token()));
    assert_eq!(receipt.kind, ReceiptKind::Pay);
    assert_eq!(receipt.amount, 1);
    assert_eq!(ctx.token_balance(PAYEE), 1);

    let out = pay.pay(id, PAYEE.into(), 3 * USDT, call_ref(2)).await.unwrap().unwrap();
    assert!(matches!(out, PayOutcome::Paid(_)));
    assert_eq!(ctx.token_balance(PAYEE), 3 * USDT + 1);
    let v = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(v.balance, 50 * USDT - 3 * USDT - 1);
    assert_eq!(v.in_flight, 0);
    // The receipt names the asset, so a provider can check it.
    let r = pay.receipt_for(id, call_ref(2)).await.unwrap().unwrap();
    assert_eq!(r.asset, PayAsset::Token(token()));
    // Mandate rules apply in token units.
    assert_eq!(
        pay.pay(id, PAYEE.into(), 5 * USDT + 1, call_ref(3)).await.unwrap(),
        Err(PayError::PerPaymentCapExceeded)
    );
    assert_eq!(
        pay.pay(id, STRANGER.into(), USDT, call_ref(4)).await.unwrap(),
        Err(PayError::PayeeNotAllowed)
    );
    assert_eq!(
        pay.pay(id, PAYEE.into(), USDT, call_ref(2)).await.unwrap(),
        Err(PayError::DuplicateCallRef)
    );
    ctx.assert_token_solvent().await;
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn a_refused_token_payment_is_credited_back() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 50 * USDT).await;
    ctx.as_(OWNER)
        .mandate()
        .grant(id, AGENT.into(), usdt_terms(&ctx, &[PAYEE]))
        .await
        .unwrap()
        .unwrap();
    // The bridge pauses the token: every transfer is refused.
    ctx.set_token_paused(true);
    let mut pay = ctx.as_(AGENT).pay();
    let out = pay.pay(id, PAYEE.into(), 4 * USDT, call_ref(1)).await.unwrap().unwrap();
    assert_eq!(out, PayOutcome::Bounced { amount: 4 * USDT });
    let v = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!((v.balance, v.in_flight), (50 * USDT, 0));
    let m = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m.remaining_in_period, 20 * USDT, "budget refunded");
    assert_eq!(pay.receipt_for(id, call_ref(1)).await.unwrap(), None);

    // While paused, withdrawals are refused by the token too, and nothing
    // is lost: the balance stays in the vault.
    let mut vault = ctx.as_(OWNER).vault();
    assert_eq!(
        vault.withdraw_token(id, 10 * USDT).await.unwrap(),
        Ok(TokenMove::Failed { balance: 50 * USDT })
    );
    assert_eq!(
        vault.close_token_vault(id).await.unwrap(),
        Ok(TokenClose::Failed { balance: 50 * USDT })
    );
    ctx.assert_token_solvent().await;

    // Resumed: the same call_ref can be used again, and money moves.
    ctx.set_token_paused(false);
    assert!(matches!(
        pay.pay(id, PAYEE.into(), 4 * USDT, call_ref(1)).await.unwrap().unwrap(),
        PayOutcome::Paid(_)
    ));
    assert_eq!(
        vault.withdraw_token(id, 10 * USDT).await.unwrap(),
        Ok(TokenMove::Done { balance: 36 * USDT })
    );
    ctx.assert_token_solvent().await;
}

#[tokio::test]
async fn pay_direct_token_moves_the_payers_own_tokens() {
    let ctx = Ctx::with_token().await;
    ctx.mint(STRANGER, 20 * USDT);
    let mut pay = ctx.as_(STRANGER).pay();
    // No approval: refused, nothing moves.
    assert_eq!(
        pay.pay_direct_token(token(), PAYEE.into(), 2 * USDT, call_ref(1)).await.unwrap(),
        Ok(PayOutcome::Bounced { amount: 2 * USDT })
    );
    ctx.approve(STRANGER, 10 * USDT);
    let out = pay
        .pay_direct_token(token(), PAYEE.into(), 2 * USDT, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    let PayOutcome::Paid(r) = out else { std::panic!("{out:?}") };
    assert_eq!((r.kind, r.asset, r.vault_id), (ReceiptKind::Direct, PayAsset::Token(token()), None));
    assert_eq!(ctx.token_balance(PAYEE), 2 * USDT);
    assert_eq!(ctx.token_balance(STRANGER), 18 * USDT);
    // The rail never held the tokens.
    assert_eq!(ctx.token_balance(ctx.program_id), 0);
    assert_eq!(
        pay.direct_receipt_for(STRANGER.into(), call_ref(1)).await.unwrap().unwrap().id,
        r.id
    );
    assert_eq!(
        pay.pay_direct_token(token(), PAYEE.into(), USDT, call_ref(1)).await.unwrap(),
        Err(PayError::DuplicateCallRef)
    );
    assert_eq!(
        pay.pay_direct_token(STRANGER.into(), PAYEE.into(), USDT, call_ref(2)).await.unwrap(),
        Err(PayError::TokenNotAllowed)
    );
    assert_eq!(
        pay.pay_direct_token(token(), STRANGER.into(), USDT, call_ref(2)).await.unwrap(),
        Err(PayError::InvalidPayee)
    );
    assert_eq!(
        pay.pay_direct_token(token(), PAYEE.into(), USDT, call_ref(2)).with_value(VARA).await.unwrap(),
        Err(PayError::UnexpectedValue)
    );
}

#[tokio::test]
async fn token_tab_draws_go_straight_to_claimable_credits() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 50 * USDT).await;
    ctx.as_(OWNER)
        .mandate()
        .grant(id, AGENT.into(), usdt_terms(&ctx, &[PROVIDER]))
        .await
        .unwrap()
        .unwrap();
    let tab_id = ctx
        .as_(AGENT)
        .tab()
        .open_tab(id, PROVIDER.into(), 10 * USDT, USDT / 100, ctx.block() + 100)
        .await
        .unwrap()
        .unwrap();
    let mut tab = ctx.as_(PROVIDER).tab();
    let info = tab.tab(tab_id).await.unwrap().unwrap();
    assert_eq!(info.asset, TabAsset::Token(token()));
    // A cent a call, three calls.
    for n in 1..=3 {
        let out = tab.draw(tab_id, USDT / 100, call_ref(n)).await.unwrap().unwrap();
        assert_eq!((out.paid_out, out.credited, out.unsettled), (0, USDT / 100, 0));
        assert_eq!(out.receipt.asset, uzoza_rail_client::tab::Asset::Token(token()));
    }
    assert_eq!(tab.credits_of(PROVIDER.into(), TabAsset::Token(token())).await.unwrap(), 3 * USDT / 100);
    assert_eq!(tab.credits_of(PROVIDER.into(), TabAsset::Vara).await.unwrap(), 0);
    ctx.assert_token_solvent().await;

    // The provider claims while the tab stays open.
    assert_eq!(
        tab.claim_token_credits(token()).await.unwrap(),
        Ok(ClaimOutcome::Claimed { amount: 3 * USDT / 100 })
    );
    assert_eq!(ctx.token_balance(PROVIDER), 3 * USDT / 100);
    assert_eq!(tab.claim_token_credits(token()).await.unwrap(), Err(TabError::NoCredits));
    assert_eq!(tab.claim_credits().await.unwrap(), Err(TabError::NoCredits));

    // Close: the undrawn amount goes back to the vault.
    let s = ctx.as_(AGENT).tab().close_tab(tab_id).await.unwrap().unwrap();
    assert_eq!(s.asset, TabAsset::Token(token()));
    assert_eq!(s.returned_to_vault, 10 * USDT - 3 * USDT / 100);
    assert_eq!((s.paid_to_provider, s.credited_to_provider), (0, 0));
    let v = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!((v.balance, v.reserved), (50 * USDT - 3 * USDT / 100, 0));
    ctx.assert_token_solvent().await;
}

#[tokio::test]
async fn a_refused_credit_claim_keeps_the_credits() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 50 * USDT).await;
    let tab_id = ctx
        .as_(OWNER)
        .tab()
        .open_tab(id, PROVIDER.into(), 5 * USDT, USDT, ctx.block() + 100)
        .await
        .unwrap()
        .unwrap();
    let mut tab = ctx.as_(PROVIDER).tab();
    tab.draw(tab_id, USDT, call_ref(1)).await.unwrap().unwrap();
    ctx.set_token_paused(true);
    assert_eq!(
        tab.claim_token_credits(token()).await.unwrap(),
        Ok(ClaimOutcome::Failed { amount: USDT })
    );
    assert_eq!(tab.credits_of(PROVIDER.into(), TabAsset::Token(token())).await.unwrap(), USDT);
    ctx.set_token_paused(false);
    assert_eq!(
        tab.claim_token_credits(token()).await.unwrap(),
        Ok(ClaimOutcome::Claimed { amount: USDT })
    );
    ctx.assert_token_solvent().await;
}

#[tokio::test]
async fn closing_needs_an_idle_vault() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 20 * USDT).await;
    let tab_id = ctx
        .as_(OWNER)
        .tab()
        .open_tab(id, PROVIDER.into(), 5 * USDT, USDT, ctx.block() + 100)
        .await
        .unwrap()
        .unwrap();
    let mut vault = ctx.as_(OWNER).vault();
    assert_eq!(vault.close_token_vault(id).await.unwrap(), Err(RailError::VaultNotEmpty));
    ctx.as_(OWNER).tab().close_tab(tab_id).await.unwrap().unwrap();
    assert_eq!(
        vault.close_token_vault(id).await.unwrap(),
        Ok(TokenClose::Closed { returned: 20 * USDT })
    );
    ctx.assert_token_solvent().await;
}

#[tokio::test]
async fn withdrawals_work_while_the_rail_is_paused_and_the_admin_cannot_touch_tokens() {
    let ctx = Ctx::with_token().await;
    let id = ctx.token_vault_for(OWNER, 20 * USDT).await;
    let admin = ctx.as_(ADMIN);
    admin.admin().pause().await.unwrap().unwrap();
    // Paused: no new token vaults, deposits or payments...
    let mut vault = ctx.as_(OWNER).vault();
    assert_eq!(vault.create_token_vault(token()).await.unwrap(), Err(RailError::Paused));
    assert_eq!(vault.deposit_token(id, USDT).await.unwrap(), Err(RailError::Paused));
    assert_eq!(
        ctx.as_(STRANGER).pay().pay_direct_token(token(), PAYEE.into(), USDT, call_ref(1)).await.unwrap(),
        Err(PayError::Paused)
    );
    // ...but the owner can always take tokens out.
    assert_eq!(vault.withdraw_token(id, 5 * USDT).await.unwrap(), Ok(TokenMove::Done { balance: 15 * USDT }));
    // The admin has no path to the tokens.
    assert_eq!(admin.vault().withdraw_token(id, USDT).await.unwrap(), Err(RailError::NotVaultOwner));
    assert_eq!(admin.vault().close_token_vault(id).await.unwrap(), Err(RailError::NotVaultOwner));
    assert_eq!(
        admin.tab().claim_token_credits(token()).await.unwrap(),
        Err(TabError::NoCredits)
    );
    admin.admin().unpause().await.unwrap().unwrap();
    ctx.assert_token_solvent().await;
}

#[tokio::test]
async fn admin_adds_tokens_and_raises_their_caps_but_never_removes_or_lowers() {
    let ctx = Ctx::with_token().await;
    let mut admin = ctx.as_(ADMIN).admin();
    let other: ActorId = 950.into();
    assert_eq!(
        ctx.as_(STRANGER).admin().add_token(other, USDT).await.unwrap(),
        Err(AdminError::NotAdmin)
    );
    assert_eq!(admin.add_token(token(), USDT).await.unwrap(), Err(AdminError::TokenAlreadyAdded));
    assert_eq!(admin.add_token(ActorId::zero(), USDT).await.unwrap(), Err(AdminError::TokenNotAllowed));
    admin.add_token(other, 7 * USDT).await.unwrap().unwrap();
    let cfg = admin.config().await.unwrap();
    assert_eq!(cfg.tokens.len(), 2);

    assert_eq!(admin.raise_token_cap(token(), TOKEN_CAP).await.unwrap(), Err(AdminError::CapNotRaised));
    assert_eq!(admin.raise_token_cap(token(), TOKEN_CAP - 1).await.unwrap(), Err(AdminError::CapNotRaised));
    assert_eq!(admin.raise_token_cap(950.into(), 8 * USDT).await.unwrap(), Ok(()));
    assert_eq!(admin.raise_token_cap(951.into(), 8 * USDT).await.unwrap(), Err(AdminError::TokenNotAllowed));
    assert_eq!(
        ctx.as_(STRANGER).admin().raise_token_cap(token(), 2 * TOKEN_CAP).await.unwrap(),
        Err(AdminError::NotAdmin)
    );
    admin.raise_token_cap(token(), 2 * TOKEN_CAP).await.unwrap().unwrap();
    let cfg = admin.config().await.unwrap();
    let t = cfg.tokens.iter().find(|t| t.token == token()).unwrap();
    assert_eq!(t.vault_cap, 2 * TOKEN_CAP);
    // A raised cap applies to existing vaults at once.
    let id = ctx.token_vault_for(OWNER, TOKEN_CAP).await;
    ctx.mint(OWNER, USDT);
    ctx.approve(OWNER, USDT);
    assert_eq!(
        ctx.as_(OWNER).vault().deposit_token(id, USDT).await.unwrap(),
        Ok(TokenMove::Done { balance: TOKEN_CAP + USDT })
    );
    // VARA and token debts are tracked separately.
    assert_eq!(admin.total_owed(AdminAsset::Vara).await.unwrap(), 0);
    assert_eq!(admin.total_owed(AdminAsset::Token(token())).await.unwrap(), TOKEN_CAP + USDT);
    ctx.assert_token_solvent().await;
}

/// xorshift64*, deterministic per seed.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Random mixes of every token operation, with the token sometimes paused
/// by its admin. After each step the rail's token debt must equal the
/// tokens it holds, its VARA debt the VARA it holds, and no vault may keep
/// anything pending or in flight.
async fn token_random_walk(seed: u64, steps: usize) {
    let ctx = Ctx::with_token().await;
    let mut rng = Rng(seed);
    let id = ctx.token_vault_for(OWNER, 100 * USDT).await;
    ctx.mint(OWNER, 10_000 * USDT);
    ctx.approve(OWNER, 10_000 * USDT);
    ctx.mint(STRANGER, 1_000 * USDT);
    ctx.approve(STRANGER, 1_000 * USDT);
    let mut terms = usdt_terms(&ctx, &[PAYEE, PROVIDER]);
    terms.period_cap = 1_000 * USDT;
    terms.lifetime_cap = 10_000 * USDT;
    terms.expires_at = ctx.block() + 100_000;
    ctx.as_(OWNER).mandate().grant(id, AGENT.into(), terms).await.unwrap().unwrap();
    let vara_id = ctx.vault_for(OWNER, 50 * VARA).await;
    let mut tabs: Vec<u64> = vec![];
    let mut paused = false;
    let mut moved = [0u32; 9];

    for step in 0..steps {
        let amount = 1 + rng.below(4 * USDT as u64) as u128;
        let r = call_ref(10_000 + step as u64);
        match rng.below(10) {
            0 => {
                paused = !paused;
                ctx.set_token_paused(paused);
            }
            1 => {
                if let Ok(TokenMove::Done { .. }) = ctx.as_(OWNER).vault().deposit_token(id, amount).await.unwrap() {
                    moved[1] += 1;
                }
            }
            2 => {
                if let Ok(TokenMove::Done { .. }) = ctx.as_(OWNER).vault().withdraw_token(id, amount).await.unwrap() {
                    moved[2] += 1;
                }
            }
            3 | 4 => {
                if let Ok(PayOutcome::Paid(_)) = ctx.as_(AGENT).pay().pay(id, PAYEE.into(), amount, r).await.unwrap() {
                    moved[3] += 1;
                }
            }
            5 => {
                if let Ok(PayOutcome::Paid(_)) =
                    ctx.as_(STRANGER).pay().pay_direct_token(token(), PAYEE.into(), amount, r).await.unwrap()
                {
                    moved[5] += 1;
                }
            }
            6 => {
                let exp = ctx.block() + 50;
                if let Ok(t) = ctx.as_(AGENT).tab().open_tab(id, PROVIDER.into(), 3 * USDT, USDT, exp).await.unwrap() {
                    tabs.push(t);
                    moved[6] += 1;
                }
            }
            7 => {
                if let Some(&t) = tabs.get(rng.below(tabs.len().max(1) as u64) as usize)
                    && ctx.as_(PROVIDER).tab().draw(t, amount.min(USDT), r).await.unwrap().is_ok()
                {
                    moved[7] += 1;
                }
            }
            8 => {
                if !tabs.is_empty() {
                    let t = tabs.swap_remove(rng.below(tabs.len() as u64) as usize);
                    let _ = ctx.as_(AGENT).tab().close_tab(t).await.unwrap();
                }
                if let Ok(ClaimOutcome::Claimed { .. }) = ctx.as_(PROVIDER).tab().claim_token_credits(token()).await.unwrap() {
                    moved[8] += 1;
                }
            }
            _ => {
                // VARA traffic alongside, on its own vault.
                let _ = ctx.as_(OWNER).vault().deposit(vara_id).with_value(VARA).await.unwrap();
                let _ = ctx.as_(OWNER).vault().withdraw(vara_id, VARA).await.unwrap();
            }
        }
        ctx.assert_token_solvent().await;
        ctx.assert_solvent().await;
        let v = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
        assert_eq!((v.in_flight, v.pending_in), (0, 0), "seed {seed:#x} step {step}");
    }
    eprintln!("seed {seed:#x}: successful moves {moved:?}");
    // Each kind of move must have happened, so the walk really exercised them.
    for (i, n) in moved.iter().enumerate() {
        if [1, 2, 3, 5, 6, 7, 8].contains(&i) {
            assert!(*n > 0, "seed {seed:#x}: no successful move of kind {i}");
        }
    }
}

#[tokio::test]
async fn token_random_walks_stay_solvent() {
    for seed in [0x5eed_0001u64, 0x5eed_0002, 0x5eed_0003] {
        token_random_walk(seed, 250).await;
    }
}
