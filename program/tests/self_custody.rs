//! Self-custody rules from the implementation plan, one section per rule,
//! each with passing and rejected cases.
//!
//! "Nobody on our team can ever move, freeze or redirect a user's money."
//!
//! Rules 5 (keys stay on the user's machine) and 6 (our servers are
//! read-only or gas-only) concern the off-chain SDK, MCP server, dashboard,
//! indexer and voucher sponsor; on-chain they hold because no method acts
//! on anyone's behalf: every call is authorised by its own signer.

mod common;

use common::*;
use sails_rs::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use uzoza_rail_client::{
    UzozaRailClient as _,
    admin::Admin as _,
    mandate::{Mandate as _, RailError as MandateError},
    pay::{Pay as _, PayOutcome, RailError as PayError},
    tab::{RailError as TabError, Tab as _},
    vault::{RailError as VaultError, Vault as _},
};

/// A vault with 100 VARA, AGENT allowed to pay PAYEE and PROVIDER, and an
/// owner-opened tab for PROVIDER with 0.5 VARA drawn and unpaid.
async fn populated() -> (Ctx, u64, u64) {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    ctx.grant(id, AGENT, ctx.terms(&[PAYEE, PROVIDER])).await;
    let tab_id = ctx
        .as_(OWNER)
        .tab()
        .open_tab(id, PROVIDER.into(), 10 * VARA, VARA, ctx.block() + 500)
        .await
        .unwrap()
        .unwrap();
    ctx.as_(PROVIDER)
        .tab()
        .draw(tab_id, VARA / 2, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    (ctx, id, tab_id)
}

// --- Rule 1: only the owner withdraws, at all times, to the owner ---

#[tokio::test]
async fn rule_1_only_the_owner_withdraws() {
    let (ctx, id, _) = populated().await;
    for who in [AGENT, ADMIN, PROVIDER, STRANGER, OWNER_2] {
        assert_eq!(
            ctx.as_(who).vault().withdraw(id, VARA).await.unwrap(),
            Err(VaultError::NotVaultOwner),
            "withdraw by {who}"
        );
        assert_eq!(
            ctx.as_(who).vault().close_vault(id).await.unwrap(),
            Err(VaultError::NotVaultOwner),
            "close by {who}"
        );
    }
    // The owner withdraws, and the value reaches the owner's own account.
    let before = ctx.balance(OWNER);
    ctx.as_(OWNER)
        .vault()
        .withdraw(id, 20 * VARA)
        .await
        .unwrap()
        .unwrap();
    assert!(ctx.balance(OWNER) + VARA > before + 20 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn rule_1_withdraw_works_at_all_times() {
    let (ctx, id, tab_id) = populated().await;
    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    // While paused: withdraw, close the tab, revoke, and close the vault.
    let mut vault = ctx.as_(OWNER).vault();
    vault.withdraw(id, 10 * VARA).await.unwrap().unwrap();
    ctx.as_(OWNER)
        .tab()
        .close_tab(tab_id)
        .await
        .unwrap()
        .unwrap();
    ctx.as_(OWNER)
        .mandate()
        .revoke(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        vault.close_vault(id).await.unwrap(),
        Ok(100 * VARA - 10 * VARA - VARA / 2)
    );
    // The provider's earned 0.5 VARA stays claimable by the provider alone.
    assert_eq!(
        ctx.as_(OWNER)
            .tab()
            .credits_of(PROVIDER.into(), uzoza_rail_client::tab::Asset::Vara)
            .await
            .unwrap(),
        VARA / 2
    );
    ctx.assert_solvent().await;
}

// --- Rule 2: no admin path to funds ---

#[tokio::test]
async fn rule_2_admin_cannot_move_change_or_block_funds() {
    let (ctx, id, tab_id) = populated().await;
    let admin = || ctx.as_(ADMIN);
    assert_eq!(
        admin().vault().withdraw(id, VARA).await.unwrap(),
        Err(VaultError::NotVaultOwner)
    );
    assert_eq!(
        admin().vault().close_vault(id).await.unwrap(),
        Err(VaultError::NotVaultOwner)
    );
    assert_eq!(
        admin()
            .mandate()
            .grant(id, ADMIN.into(), ctx.terms(&[ADMIN]))
            .await
            .unwrap(),
        Err(MandateError::NotVaultOwner)
    );
    assert_eq!(
        admin().mandate().revoke(id, AGENT.into()).await.unwrap(),
        Err(MandateError::NotVaultOwner)
    );
    assert_eq!(
        admin()
            .pay()
            .pay(id, ADMIN.into(), VARA, call_ref(9))
            .await
            .unwrap(),
        Err(PayError::MandateNotFound)
    );
    assert_eq!(
        admin()
            .tab()
            .open_tab(id, ADMIN.into(), VARA, VARA, ctx.block() + 50)
            .await
            .unwrap(),
        Err(TabError::MandateNotFound)
    );
    assert_eq!(
        admin().tab().close_tab(tab_id).await.unwrap(),
        Err(TabError::TabCloseNotAllowed)
    );
    assert_eq!(
        admin().tab().draw(tab_id, VARA, call_ref(9)).await.unwrap(),
        Err(TabError::NotTabProvider)
    );
    assert_eq!(
        admin().tab().claim_credits().await.unwrap(),
        Err(TabError::NoCredits)
    );
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn rule_2_admin_calls_change_no_balance() {
    let (ctx, id, tab_id) = populated().await;
    let snapshot = |ctx: &Ctx| {
        let q = ctx.as_(STRANGER);
        (
            q.vault().vault(id).query().unwrap(),
            q.tab().tab(tab_id).query().unwrap(),
            q.tab().credits_of(PROVIDER.into(), uzoza_rail_client::tab::Asset::Vara).query().unwrap(),
            ctx.program_balance(),
        )
    };
    let before = snapshot(&ctx);
    let mut admin = ctx.as_(ADMIN).admin();
    admin.pause().await.unwrap().unwrap();
    assert_eq!(snapshot(&ctx), before);
    admin.unpause().await.unwrap().unwrap();
    assert_eq!(snapshot(&ctx), before);
    admin.raise_vault_cap(u128::MAX).await.unwrap().unwrap();
    assert_eq!(snapshot(&ctx), before);
    admin.renounce().await.unwrap().unwrap();
    assert_eq!(snapshot(&ctx), before);
    // Renounced: the role is gone for good.
    assert_eq!(
        admin.pause().await.unwrap(),
        Err(uzoza_rail_client::admin::RailError::NotAdmin)
    );
}

#[tokio::test]
async fn rule_2_pause_stops_new_money_in_and_payments_only() {
    let (ctx, id, tab_id) = populated().await;
    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    // Refused while paused.
    assert_eq!(
        ctx.as_(OWNER)
            .vault()
            .deposit(id)
            .with_value(VARA)
            .await
            .unwrap(),
        Err(VaultError::Paused)
    );
    assert_eq!(
        ctx.as_(AGENT)
            .pay()
            .pay(id, PAYEE.into(), VARA, call_ref(2))
            .await
            .unwrap(),
        Err(PayError::Paused)
    );
    assert_eq!(
        ctx.as_(PROVIDER)
            .tab()
            .draw(tab_id, VARA, call_ref(2))
            .await
            .unwrap(),
        Err(TabError::Paused)
    );
    // Allowed while paused: every way out for owners and providers.
    ctx.as_(OWNER)
        .vault()
        .withdraw(id, VARA)
        .await
        .unwrap()
        .unwrap();
    ctx.as_(PROVIDER)
        .tab()
        .close_tab(tab_id)
        .await
        .unwrap()
        .unwrap();
    ctx.assert_solvent().await;
}

// --- Rule 3: no upgrade path; no method migrates or sweeps balances ---

/// Every exported method, per service. Adding, removing or renaming one
/// changes the custody surface and must be reviewed: update this list
/// deliberately, never to make the test pass.
#[test]
fn rule_3_exported_surface_is_exactly_the_reviewed_one() {
    let expected: BTreeMap<&str, BTreeSet<&str>> = [
        (
            "Vault",
            &[
                "CloseTokenVault",
                "CloseVault",
                "CreateTokenVault",
                "CreateVault",
                "Deposit",
                "DepositToken",
                "Vault",
                "VaultsOf",
                "Withdraw",
                "WithdrawToken",
            ][..],
        ),
        (
            "Mandate",
            &["AgentsOf", "Grant", "Mandate", "MandatesOf", "Revoke"][..],
        ),
        (
            "Pay",
            &[
                "DirectReceiptFor",
                "Pay",
                "PayDirect",
                "PayDirectToken",
                "ReceiptFor",
                "RecentReceipts",
            ][..],
        ),
        (
            "Tab",
            &[
                "ClaimCredits",
                "ClaimTokenCredits",
                "CloseTab",
                "CreditsOf",
                "Draw",
                "OpenTab",
                "Tab",
                "TabsOf",
                "TabsOfProvider",
            ][..],
        ),
        // The admin can pause, raise deposit caps, add tokens, hand the role
        // over in two steps, and renounce. Nothing else.
        (
            "Admin",
            &[
                "AcceptAdmin",
                "AddToken",
                "Config",
                "Pause",
                "ProposeAdmin",
                "RaiseTokenCap",
                "RaiseVaultCap",
                "Renounce",
                "TotalOwed",
                "Unpause",
            ][..],
        ),
    ]
    .into_iter()
    .map(|(s, fns)| (s, fns.iter().copied().collect()))
    .collect();

    let idl = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/client/uzoza_rail_client.idl"
    ))
    .expect("IDL generated by the build");
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut service = None;
    let mut in_functions = false;
    for line in idl.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("service ") {
            service = Some(rest.split('@').next().unwrap().trim().to_string());
            found.entry(service.clone().unwrap()).or_default();
        } else if line == "functions {" {
            in_functions = true;
        } else if in_functions && line == "}" {
            in_functions = false;
        } else if in_functions
            && line.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && let Some(name) = line.split('(').next()
        {
            found
                .get_mut(service.as_ref().unwrap())
                .unwrap()
                .insert(name.to_string());
        }
    }
    let found: BTreeMap<&str, BTreeSet<&str>> = found
        .iter()
        .map(|(s, f)| (s.as_str(), f.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(found, expected);
}

/// Every way value can leave the program, by source scan. Value leaves
/// only through (a) one outgoing transfer, used by `pay` and `pay_direct`,
/// and (b) replies, which Gear always delivers to the caller. There is no
/// exit, sweep or code-upgrade call.
#[test]
fn rule_3_value_leaves_only_through_reviewed_paths() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/app/src");
    let mut sources = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        // Strip line comments so documentation does not count.
        let code: String = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| l.split("//").next().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        sources.insert(name, code);
    }
    let count = |needle: &str| -> BTreeMap<String, usize> {
        sources
            .iter()
            .map(|(f, c)| (f.clone(), c.matches(needle).count()))
            .filter(|(_, n)| *n > 0)
            .collect()
    };
    let one = |f: &str, n: usize| BTreeMap::from([(f.to_string(), n)]);

    // Every outgoing message with a reply goes through `send_settled`,
    // which settles the books in the reply hook. Its two sends live only
    // there. The delayed auto-close message carries no value (its value
    // argument is 0, checked below).
    assert_eq!(count("send_bytes_with_gas_for_reply("), one("state.rs", 1));
    assert_eq!(count("send_bytes_for_reply("), one("state.rs", 1));
    assert_eq!(count("send_bytes_with_gas_delayed"), one("tab.rs", 1));
    assert!(
        sources["tab.rs"].contains("AUTO_CLOSE_GAS,\n        0,\n        delay,"),
        "the delayed close must carry zero value"
    );
    assert_eq!(
        count("send_settled("),
        BTreeMap::from([
            ("pay.rs".to_string(), 3),
            ("tab.rs".to_string(), 1),
            ("vault.rs".to_string(), 3),
        ])
    );
    // VARA leaves only to the payee: `pay` (zero gas, the payee's own
    // address) and `pay_direct`.
    assert_eq!(count("(payee, vec![], Some(0), amount)"), one("pay.rs", 1));
    assert_eq!(count("send_settled(payee, vec![], Some(0), amount,"), one("pay.rs", 1));
    // Token messages go only to the vault's or the named registered token,
    // and move tokens only to their one allowed destination:
    // `Transfer` of the rail's own tokens to the payee (`pay`), the caller
    // checked to be the owner (`withdraw_token`, `close_token_vault`), or
    // the provider claiming its own credits...
    assert_eq!(
        count("token::transfer("),
        BTreeMap::from([
            ("pay.rs".to_string(), 1),
            ("tab.rs".to_string(), 1),
            ("vault.rs".to_string(), 2),
        ])
    );
    assert_eq!(count("token::transfer(payee, amount)"), one("pay.rs", 1));
    assert_eq!(count("token::transfer(caller, amount)"), one("vault.rs", 2));
    assert_eq!(count("token::transfer(provider, amount)"), one("tab.rs", 1));
    // ...and `TransferFrom` of approved tokens: from the caller into the
    // rail (`deposit_token`), or from the payer to the payee
    // (`pay_direct_token`).
    assert_eq!(
        count("token::transfer_from("),
        BTreeMap::from([("pay.rs".to_string(), 1), ("vault.rs".to_string(), 1)])
    );
    assert_eq!(
        count("token::transfer_from(caller, Syscall::program_id(), amount)"),
        one("vault.rs", 1)
    );
    assert_eq!(count("token::transfer_from(payer, payee, amount)"), one("pay.rs", 1));
    // token.rs only builds payloads; it sends nothing itself.
    assert!(!sources["token.rs"].contains("send_bytes"));
    // Replies carrying value, each to its caller: withdraw and close_vault
    // (owner), draw and close_tab (provider), claim_credits (own credits),
    // and the pay_direct bounce refund (payer's own value).
    assert_eq!(
        count("with_value("),
        BTreeMap::from([
            ("pay.rs".to_string(), 1),
            ("tab.rs".to_string(), 3),
            ("vault.rs".to_string(), 2),
        ])
    );
    // No other syscall that moves value or replaces the program.
    for forbidden in [
        "exit(",
        "send_bytes(",
        "send_bytes_with_gas(",
        "reply_bytes",
        "create_program",
        "send_bytes_from_reservation",
    ] {
        assert_eq!(count(forbidden), BTreeMap::new(), "{forbidden}");
    }
}

// --- Rule 4: the agent key is a session key ---

#[tokio::test]
async fn rule_4_agent_spends_only_inside_its_mandate() {
    let (ctx, id, tab_id) = populated().await;
    let agent = || ctx.as_(AGENT);
    // Inside the mandate: pay a whitelisted payee and open a tab.
    assert!(matches!(
        agent()
            .pay()
            .pay(id, PAYEE.into(), 2 * VARA, call_ref(3))
            .await
            .unwrap(),
        Ok(PayOutcome::Paid(_))
    ));
    agent()
        .tab()
        .open_tab(id, PROVIDER.into(), 3 * VARA, VARA, ctx.block() + 100)
        .await
        .unwrap()
        .unwrap();
    // Outside it: everything else is refused.
    assert_eq!(
        agent().vault().withdraw(id, VARA).await.unwrap(),
        Err(VaultError::NotVaultOwner)
    );
    assert_eq!(
        agent().vault().close_vault(id).await.unwrap(),
        Err(VaultError::NotVaultOwner)
    );
    let mut raised = ctx.terms(&[PAYEE, PROVIDER, AGENT]);
    raised.per_payment_cap = 50 * VARA;
    raised.period_cap = 100 * VARA;
    assert_eq!(
        agent()
            .mandate()
            .grant(id, AGENT.into(), raised)
            .await
            .unwrap(),
        Err(MandateError::NotVaultOwner)
    );
    assert_eq!(
        agent()
            .pay()
            .pay(id, AGENT.into(), VARA, call_ref(4))
            .await
            .unwrap(),
        Err(PayError::PayeeNotAllowed)
    );
    assert_eq!(
        agent()
            .pay()
            .pay(id, PAYEE.into(), 6 * VARA, call_ref(4))
            .await
            .unwrap(),
        Err(PayError::PerPaymentCapExceeded)
    );
    assert_eq!(
        agent()
            .tab()
            .open_tab(id, STRANGER.into(), VARA, VARA, ctx.block() + 100)
            .await
            .unwrap(),
        Err(TabError::PayeeNotAllowed)
    );
    // It cannot close the owner's tab, or draw from it.
    assert_eq!(
        agent().tab().close_tab(tab_id).await.unwrap(),
        Err(TabError::TabCloseNotAllowed)
    );
    assert_eq!(
        agent().tab().draw(tab_id, VARA, call_ref(5)).await.unwrap(),
        Err(TabError::NotTabProvider)
    );
    ctx.assert_solvent().await;
}

// --- Rule 7: payees are paid directly ---

#[tokio::test]
async fn rule_7_payees_are_paid_in_the_same_call() {
    let (ctx, id, tab_id) = populated().await;
    let before = ctx.balance(PAYEE);
    ctx.as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), 3 * VARA, call_ref(6))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ctx.balance(PAYEE), before + 3 * VARA);
    // A provider is paid in the reply to its own draw once 1 VARA is due.
    let out = ctx
        .as_(PROVIDER)
        .tab()
        .draw(tab_id, VARA / 2, call_ref(7))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.paid_out, VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn rule_7_no_pooled_provider_balance_anyone_else_can_release() {
    let (ctx, id, tab_id) = populated().await;
    ctx.as_(OWNER)
        .tab()
        .close_tab(tab_id)
        .await
        .unwrap()
        .unwrap();
    // The only provider money the rail holds is this provider's own
    // sub-ED remainder, which only that provider can claim.
    assert_eq!(
        ctx.as_(STRANGER)
            .tab()
            .credits_of(PROVIDER.into(), uzoza_rail_client::tab::Asset::Vara)
            .await
            .unwrap(),
        VARA / 2
    );
    for who in [OWNER, ADMIN, STRANGER, AGENT, PROVIDER_2] {
        assert_eq!(
            ctx.as_(who).tab().claim_credits().await.unwrap(),
            Err(TabError::NoCredits),
            "claim by {who}"
        );
    }
    // A payment the payee cannot accept is never held: it goes straight back.
    let program_payee = ctx.deploy_program_payee(b"payee").await;
    let mut t = ctx.terms(&[PAYEE]);
    t.payees.push(program_payee);
    ctx.grant(id, AGENT, t).await;
    assert_eq!(
        ctx.as_(AGENT)
            .pay()
            .pay(id, program_payee, VARA, call_ref(8))
            .await
            .unwrap(),
        Ok(PayOutcome::Bounced { amount: VARA })
    );
    ctx.assert_solvent().await;
}

/// Nobody without a role can take anything: a stranger calling every
/// method only ever pays gas.
#[tokio::test]
async fn a_stranger_can_extract_nothing() {
    let (ctx, id, tab_id) = populated().await;
    let held = ctx.program_balance();
    let s = || ctx.as_(STRANGER);
    let _ = s().vault().withdraw(id, VARA).await.unwrap();
    let _ = s().vault().close_vault(id).await.unwrap();
    let _ = s()
        .mandate()
        .grant(id, STRANGER.into(), ctx.terms(&[STRANGER]))
        .await
        .unwrap();
    let _ = s().mandate().revoke(id, AGENT.into()).await.unwrap();
    let _ = s()
        .pay()
        .pay(id, STRANGER.into(), VARA, call_ref(10))
        .await
        .unwrap();
    let _ = s()
        .tab()
        .open_tab(id, STRANGER.into(), VARA, VARA, ctx.block() + 50)
        .await
        .unwrap();
    let _ = s().tab().draw(tab_id, VARA, call_ref(11)).await.unwrap();
    let _ = s().tab().close_tab(tab_id).await.unwrap();
    let _ = s().tab().claim_credits().await.unwrap();
    let _ = s().admin().pause().await.unwrap();
    let _ = s().admin().renounce().await.unwrap();
    assert_eq!(ctx.program_balance(), held);
    let vault = s().vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.owner, OWNER.into());
    assert_eq!(vault.balance + vault.reserved, held);
    ctx.assert_solvent().await;
}

/// Handing the admin role over changes who can pause, nothing else: the new
/// admin is just as powerless over funds.
#[tokio::test]
async fn rule_2_admin_handover_keeps_the_role_pause_only() {
    let (ctx, id, tab_id) = populated().await;
    ctx.as_(ADMIN)
        .admin()
        .propose_admin(STRANGER.into())
        .await
        .unwrap()
        .unwrap();
    ctx.as_(STRANGER)
        .admin()
        .accept_admin()
        .await
        .unwrap()
        .unwrap();
    let new_admin = || ctx.as_(STRANGER);
    new_admin().admin().pause().await.unwrap().unwrap();
    assert_eq!(
        new_admin().vault().withdraw(id, VARA).await.unwrap(),
        Err(VaultError::NotVaultOwner)
    );
    assert_eq!(
        new_admin().tab().close_tab(tab_id).await.unwrap(),
        Err(TabError::TabCloseNotAllowed)
    );
    // Exits still work while the new admin has the rail paused.
    ctx.as_(OWNER)
        .vault()
        .withdraw(id, VARA)
        .await
        .unwrap()
        .unwrap();
    ctx.assert_solvent().await;
}
