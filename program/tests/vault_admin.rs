//! Vault and Admin services, including self-custody rules 1 (only the owner
//! withdraws, even while paused) and 2 (no admin path to funds).

mod common;

use common::*;
use uzoza_rail_client::{
    UzozaRailClient as _,
    admin::{Admin as _, RailError as AdminError},
    mandate::Mandate as _,
    pay::Pay as _,
    vault::{RailError, Vault as _},
};

#[tokio::test]
async fn create_deposit_withdraw_round_trip() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();

    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    assert_eq!(id, 1);

    let bal = vault
        .deposit(id)
        .with_value(50 * VARA)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bal, 150 * VARA);
    assert_eq!(ctx.program_balance(), 150 * VARA);

    let info = vault.vault(id).await.unwrap().unwrap();
    assert_eq!(info.owner, OWNER.into());
    assert_eq!(info.balance, 150 * VARA);
    assert_eq!(info.reserved, 0);
    assert_eq!(info.in_flight, 0);

    let before = ctx.balance(OWNER);
    let left = vault.withdraw(id, 40 * VARA).await.unwrap().unwrap();
    assert_eq!(left, 110 * VARA);
    assert_eq!(ctx.program_balance(), 110 * VARA);
    // The owner received 40 VARA, minus gas paid for the call.
    let gained = ctx.balance(OWNER) + VARA - before;
    assert!(gained > 39 * VARA && gained <= 41 * VARA, "gained {gained}");

    let all = vault.vaults_of(OWNER.into()).await.unwrap();
    assert_eq!(all.len(), 1);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn create_vault_requires_a_deposit() {
    let ctx = Ctx::new().await;
    let res = ctx.as_(OWNER).vault().create_vault().await.unwrap();
    assert_eq!(res, Err(RailError::ZeroAmount));
    assert!(
        ctx.as_(OWNER)
            .vault()
            .vaults_of(OWNER.into())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn vaults_per_owner_are_capped() {
    let ctx = Ctx::new().await;
    let max = ctx
        .as_(OWNER)
        .admin()
        .config()
        .await
        .unwrap()
        .max_vaults_per_owner;
    let mut ids = vec![];
    for _ in 0..max {
        ids.push(ctx.vault_for(OWNER, VARA).await);
    }
    let res = ctx
        .as_(OWNER)
        .vault()
        .create_vault()
        .with_value(VARA)
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::TooManyVaults));
    // The cap is per owner: someone else can still open one.
    ctx.vault_for(OWNER_2, VARA).await;
    // Closing a vault frees a slot.
    ctx.as_(OWNER)
        .vault()
        .close_vault(ids[0])
        .await
        .unwrap()
        .unwrap();
    ctx.vault_for(OWNER, VARA).await;
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn only_owner_withdraws() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;

    for who in [STRANGER, AGENT, ADMIN] {
        let res = ctx.as_(who).vault().withdraw(id, 10 * VARA).await.unwrap();
        assert_eq!(res, Err(RailError::NotVaultOwner), "caller {who}");
        let res = ctx.as_(who).vault().close_vault(id).await.unwrap();
        assert_eq!(res, Err(RailError::NotVaultOwner), "caller {who}");
    }
    assert_eq!(ctx.program_balance(), 100 * VARA);
}

#[tokio::test]
async fn only_owner_deposits() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, VARA).await;
    let res = ctx
        .as_(STRANGER)
        .vault()
        .deposit(id)
        .with_value(10 * VARA)
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::NotVaultOwner));
    // The rejected deposit's value went back to the sender.
    assert_eq!(ctx.program_balance(), VARA);
}

#[tokio::test]
async fn withdraw_rejects_overdraw_zero_dust_and_value() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();
    let id = ctx.vault_for(OWNER, 10 * VARA).await;

    assert_eq!(
        vault.withdraw(id, 11 * VARA).await.unwrap(),
        Err(RailError::InsufficientBalance)
    );
    assert_eq!(
        vault.withdraw(id, 0).await.unwrap(),
        Err(RailError::ZeroAmount)
    );
    assert_eq!(
        vault.withdraw(id, ED - 1).await.unwrap(),
        Err(RailError::BelowExistentialDeposit)
    );
    assert_eq!(
        vault.withdraw(99, VARA).await.unwrap(),
        Err(RailError::VaultNotFound)
    );
    assert_eq!(
        vault.withdraw(id, VARA).with_value(VARA).await.unwrap(),
        Err(RailError::UnexpectedValue)
    );
    assert_eq!(ctx.program_balance(), 10 * VARA);
    // Withdrawing everything leaves an empty vault.
    assert_eq!(vault.withdraw(id, 10 * VARA).await.unwrap(), Ok(0));
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn deposit_cap_is_enforced() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();
    assert_eq!(
        vault
            .create_vault()
            .with_value(VAULT_CAP + VARA)
            .await
            .unwrap(),
        Err(RailError::VaultCapExceeded)
    );
    let id = ctx.vault_for(OWNER, VAULT_CAP - VARA).await;
    assert_eq!(
        vault.deposit(id).with_value(2 * VARA).await.unwrap(),
        Err(RailError::VaultCapExceeded)
    );
    vault.deposit(id).with_value(VARA).await.unwrap().unwrap();
    assert_eq!(ctx.program_balance(), VAULT_CAP);
}

#[tokio::test]
async fn deposit_without_value_rejected() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, VARA).await;
    let res = ctx.as_(OWNER).vault().deposit(id).await.unwrap();
    assert_eq!(res, Err(RailError::ZeroAmount));
}

#[tokio::test]
async fn close_vault_returns_everything_and_revokes_mandates() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 30 * VARA).await;
    ctx.grant(id, AGENT, ctx.terms(&[PAYEE])).await;

    let before = ctx.balance(OWNER);
    let returned = ctx
        .as_(OWNER)
        .vault()
        .close_vault(id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(returned, 30 * VARA);
    let gained = ctx.balance(OWNER) + VARA - before;
    assert!(gained > 29 * VARA && gained <= 31 * VARA, "gained {gained}");

    assert!(ctx.as_(OWNER).vault().vault(id).await.unwrap().is_none());
    assert!(
        ctx.as_(OWNER)
            .vault()
            .vaults_of(OWNER.into())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        ctx.as_(OWNER)
            .mandate()
            .mandate(id, AGENT.into())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        ctx.as_(OWNER)
            .mandate()
            .mandates_of(AGENT.into())
            .await
            .unwrap()
            .is_empty()
    );
    // The agent can no longer pay from it.
    let res = ctx
        .as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap();
    assert_eq!(res, Err(uzoza_rail_client::pay::RailError::VaultNotFound));
    assert_eq!(ctx.program_balance(), 0);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn close_vault_recovers_dust_with_a_top_up() {
    // Leave 0.5 VARA in the vault: below ED, so it cannot be withdrawn alone.
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 3 * VARA / 2).await;
    ctx.grant(id, AGENT, ctx.terms(&[PAYEE])).await;
    ctx.as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    let mut vault = ctx.as_(OWNER).vault();
    assert_eq!(
        vault.withdraw(id, VARA / 2).await.unwrap(),
        Err(RailError::BelowExistentialDeposit)
    );
    assert_eq!(
        vault.close_vault(id).await.unwrap(),
        Err(RailError::BelowExistentialDeposit)
    );
    // Topping up with 1 VARA returns 1.5 VARA in the same reply.
    let returned = vault
        .close_vault(id)
        .with_value(VARA)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(returned, 3 * VARA / 2);
    assert_eq!(ctx.program_balance(), 0);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn close_empty_vault() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, VARA).await;
    let mut vault = ctx.as_(OWNER).vault();
    vault.withdraw(id, VARA).await.unwrap().unwrap();
    assert_eq!(vault.close_vault(id).await.unwrap(), Ok(0));
    assert_eq!(
        vault.close_vault(id).await.unwrap(),
        Err(RailError::VaultNotFound)
    );
}

// --- Self-custody rule 1: withdraw works while paused ---

#[tokio::test]
async fn withdraw_and_close_work_while_paused() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    let id2 = ctx.vault_for(OWNER, 5 * VARA).await;

    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    assert!(ctx.as_(OWNER).admin().config().await.unwrap().paused);

    // New deposits are refused while paused...
    assert_eq!(
        vault.deposit(id).with_value(VARA).await.unwrap(),
        Err(RailError::Paused)
    );
    assert_eq!(
        vault.create_vault().with_value(VARA).await.unwrap(),
        Err(RailError::Paused)
    );
    // ...but the owner can always take their money out.
    let left = vault.withdraw(id, 100 * VARA).await.unwrap().unwrap();
    assert_eq!(left, 0);
    assert_eq!(vault.close_vault(id2).await.unwrap(), Ok(5 * VARA));
    assert_eq!(ctx.program_balance(), 0);
    ctx.assert_solvent().await;
}

// --- Self-custody rule 2: no admin path to funds ---

#[tokio::test]
async fn admin_cannot_move_funds() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;

    let mut admin_vault = ctx.as_(ADMIN).vault();
    assert_eq!(
        admin_vault.withdraw(id, VARA).await.unwrap(),
        Err(RailError::NotVaultOwner)
    );
    assert_eq!(
        admin_vault.close_vault(id).await.unwrap(),
        Err(RailError::NotVaultOwner)
    );

    // Every admin call leaves every balance untouched.
    let mut admin = ctx.as_(ADMIN).admin();
    admin.pause().await.unwrap().unwrap();
    admin.unpause().await.unwrap().unwrap();
    admin.renounce().await.unwrap().unwrap();
    assert_eq!(ctx.program_balance(), 100 * VARA);
    let info = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(info.balance, 100 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn admin_calls_refuse_attached_value() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(ADMIN).admin();
    assert_eq!(
        admin.pause().with_value(VARA).await.unwrap(),
        Err(AdminError::UnexpectedValue)
    );
    assert_eq!(
        admin.unpause().with_value(VARA).await.unwrap(),
        Err(AdminError::UnexpectedValue)
    );
    assert_eq!(
        admin.renounce().with_value(VARA).await.unwrap(),
        Err(AdminError::UnexpectedValue)
    );
    // Nothing was stranded in the program.
    assert_eq!(ctx.program_balance(), 0);
    assert_eq!(admin.config().await.unwrap().admin, Some(ADMIN.into()));
}

#[tokio::test]
async fn only_admin_pauses() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(STRANGER).admin();
    assert_eq!(admin.pause().await.unwrap(), Err(AdminError::NotAdmin));
    assert_eq!(admin.unpause().await.unwrap(), Err(AdminError::NotAdmin));
    assert_eq!(admin.renounce().await.unwrap(), Err(AdminError::NotAdmin));
}

#[tokio::test]
async fn renounce_is_permanent_and_unpauses() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(ADMIN).admin();
    admin.pause().await.unwrap().unwrap();
    admin.renounce().await.unwrap().unwrap();

    let cfg = admin.config().await.unwrap();
    assert_eq!(cfg.admin, None);
    assert!(!cfg.paused);
    assert_eq!(admin.pause().await.unwrap(), Err(AdminError::NotAdmin));
}

#[tokio::test]
async fn config_reports_limits() {
    let ctx = Ctx::new().await;
    let cfg = ctx.as_(STRANGER).admin().config().await.unwrap();
    assert_eq!(cfg.vault_cap, VAULT_CAP);
    assert_eq!(cfg.max_payees, 32);
    assert_eq!(cfg.max_vaults_per_owner, 16);
    assert_eq!(cfg.max_agents_per_vault, 16);
    assert_eq!(cfg.max_receipts_per_vault, 128);
    assert_eq!(cfg.receipt_retention_blocks, 28_800);
}

#[tokio::test]
async fn total_owed_tracks_program_balance() {
    let ctx = Ctx::new().await;
    let id1 = ctx.vault_for(OWNER, 30 * VARA).await;
    ctx.vault_for(OWNER_2, 20 * VARA).await;
    ctx.as_(OWNER)
        .vault()
        .withdraw(id1, 5 * VARA)
        .await
        .unwrap()
        .unwrap();

    let owed = ctx.as_(ADMIN).admin().total_owed(uzoza_rail_client::admin::Asset::Vara).await.unwrap();
    assert_eq!(owed, 45 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn vault_ids_are_never_reused() {
    let ctx = Ctx::new().await;
    let a = ctx.vault_for(OWNER, VARA).await;
    ctx.as_(OWNER)
        .vault()
        .close_vault(a)
        .await
        .unwrap()
        .unwrap();
    let b = ctx.vault_for(OWNER, VARA).await;
    assert_ne!(a, b);
}

#[tokio::test]
async fn admin_role_is_handed_over_in_two_steps() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(ADMIN).admin();
    admin.propose_admin(OWNER_2.into()).await.unwrap().unwrap();
    let cfg = admin.config().await.unwrap();
    assert_eq!(cfg.admin, Some(ADMIN.into()));
    assert_eq!(cfg.pending_admin, Some(OWNER_2.into()));

    // Only the proposed account can accept, and until it does the old admin
    // keeps the role.
    assert_eq!(
        ctx.as_(STRANGER).admin().accept_admin().await.unwrap(),
        Err(AdminError::NotPendingAdmin)
    );
    admin.pause().await.unwrap().unwrap();
    ctx.as_(OWNER_2)
        .admin()
        .accept_admin()
        .await
        .unwrap()
        .unwrap();

    let cfg = admin.config().await.unwrap();
    assert_eq!(cfg.admin, Some(OWNER_2.into()));
    assert_eq!(cfg.pending_admin, None);
    // The old admin has lost the role; the new one has it.
    assert_eq!(admin.unpause().await.unwrap(), Err(AdminError::NotAdmin));
    ctx.as_(OWNER_2).admin().unpause().await.unwrap().unwrap();
    // A second accept does nothing.
    assert_eq!(
        ctx.as_(OWNER_2).admin().accept_admin().await.unwrap(),
        Err(AdminError::NotPendingAdmin)
    );
}

#[tokio::test]
async fn admin_handover_rejects_bad_proposals() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(ADMIN).admin();
    for bad in [
        sails_rs::prelude::ActorId::zero(),
        ctx.program_id,
        ADMIN.into(),
    ] {
        assert_eq!(
            admin.propose_admin(bad).await.unwrap(),
            Err(AdminError::InvalidAdmin)
        );
    }
    assert_eq!(
        ctx.as_(STRANGER)
            .admin()
            .propose_admin(STRANGER.into())
            .await
            .unwrap(),
        Err(AdminError::NotAdmin)
    );
    assert_eq!(
        admin
            .propose_admin(OWNER_2.into())
            .with_value(VARA)
            .await
            .unwrap(),
        Err(AdminError::UnexpectedValue)
    );
    // A new proposal replaces the last one.
    admin.propose_admin(OWNER.into()).await.unwrap().unwrap();
    admin.propose_admin(OWNER_2.into()).await.unwrap().unwrap();
    assert_eq!(
        ctx.as_(OWNER).admin().accept_admin().await.unwrap(),
        Err(AdminError::NotPendingAdmin)
    );
}

#[tokio::test]
async fn renounce_cancels_a_pending_handover() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(ADMIN).admin();
    admin.propose_admin(OWNER_2.into()).await.unwrap().unwrap();
    admin.renounce().await.unwrap().unwrap();
    assert_eq!(admin.config().await.unwrap().pending_admin, None);
    assert_eq!(
        ctx.as_(OWNER_2).admin().accept_admin().await.unwrap(),
        Err(AdminError::NotPendingAdmin)
    );
    assert_eq!(admin.config().await.unwrap().admin, None);
}

#[tokio::test]
async fn admin_raises_the_vault_cap_and_deposits_follow() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();
    let id = ctx.vault_for(OWNER, VAULT_CAP).await;
    assert_eq!(
        vault.deposit(id).with_value(VARA).await.unwrap(),
        Err(RailError::VaultCapExceeded)
    );

    let mut admin = ctx.as_(ADMIN).admin();
    admin.raise_vault_cap(2 * VAULT_CAP).await.unwrap().unwrap();
    assert_eq!(admin.config().await.unwrap().vault_cap, 2 * VAULT_CAP);

    // The existing vault and a new one can both hold up to the new cap.
    vault.deposit(id).with_value(VAULT_CAP).await.unwrap().unwrap();
    assert_eq!(
        vault.deposit(id).with_value(VARA).await.unwrap(),
        Err(RailError::VaultCapExceeded)
    );
    ctx.vault_for(OWNER, 2 * VAULT_CAP).await;
    assert_eq!(ctx.program_balance(), 4 * VAULT_CAP);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn raising_the_cap_to_max_removes_it() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(ADMIN).admin();
    admin.raise_vault_cap(u128::MAX).await.unwrap().unwrap();
    assert_eq!(admin.config().await.unwrap().vault_cap, u128::MAX);
    // Nothing is above u128::MAX, so the cap is gone for good.
    assert_eq!(
        admin.raise_vault_cap(u128::MAX).await.unwrap(),
        Err(AdminError::CapNotRaised)
    );
    ctx.vault_for(OWNER, VAULT_CAP + VARA).await;
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn vault_cap_can_never_go_down() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(ADMIN).admin();
    assert_eq!(
        admin.raise_vault_cap(VAULT_CAP).await.unwrap(),
        Err(AdminError::CapNotRaised)
    );
    assert_eq!(
        admin.raise_vault_cap(VAULT_CAP - 1).await.unwrap(),
        Err(AdminError::CapNotRaised)
    );
    assert_eq!(
        admin.raise_vault_cap(0).await.unwrap(),
        Err(AdminError::CapNotRaised)
    );
    assert_eq!(admin.config().await.unwrap().vault_cap, VAULT_CAP);
}

#[tokio::test]
async fn only_the_admin_raises_the_cap() {
    let ctx = Ctx::new().await;
    for who in [STRANGER, OWNER, AGENT] {
        assert_eq!(
            ctx.as_(who)
                .admin()
                .raise_vault_cap(2 * VAULT_CAP)
                .await
                .unwrap(),
            Err(AdminError::NotAdmin)
        );
    }
    assert_eq!(
        ctx.as_(ADMIN)
            .admin()
            .raise_vault_cap(2 * VAULT_CAP)
            .with_value(VARA)
            .await
            .unwrap(),
        Err(AdminError::UnexpectedValue)
    );
    // After renouncing, the cap stays where it is for good.
    let mut admin = ctx.as_(ADMIN).admin();
    admin.renounce().await.unwrap().unwrap();
    assert_eq!(
        admin.raise_vault_cap(2 * VAULT_CAP).await.unwrap(),
        Err(AdminError::NotAdmin)
    );
    assert_eq!(admin.config().await.unwrap().vault_cap, VAULT_CAP);
}
