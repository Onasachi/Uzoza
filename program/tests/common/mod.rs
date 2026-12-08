#![allow(dead_code)]

use sails_rs::{
    client::*,
    gtest::{System, constants::EXISTENTIAL_DEPOSIT},
    prelude::*,
};
use uzoza_rail_client::{
    UzozaRailClient as _, UzozaRailClientCtors as _, UzozaRailClientProgram,
    admin::Admin as _,
    mandate::{Mandate as _, MandateTerms},
    vault::Vault as _,
};

pub const ADMIN: u64 = 100;
pub const OWNER: u64 = 101;
pub const AGENT: u64 = 102;
pub const PAYEE: u64 = 103;
pub const STRANGER: u64 = 104;
pub const PAYEE_2: u64 = 105;
pub const OWNER_2: u64 = 106;
pub const AGENT_2: u64 = 107;
/// A provider account funded for gas, so it can call `draw`.
pub const PROVIDER: u64 = 108;
pub const PROVIDER_2: u64 = 109;

pub const VARA: u128 = 1_000_000_000_000;
pub const ED: u128 = EXISTENTIAL_DEPOSIT;
pub const VAULT_CAP: u128 = 10_000 * VARA;

pub type Rail = Actor<UzozaRailClientProgram, GtestEnv>;

pub struct Ctx {
    pub env: GtestEnv,
    pub code_id: CodeId,
    pub program_id: ActorId,
    /// Program balance right after deploy, before any deposit.
    pub base_balance: u128,
}

impl Ctx {
    pub async fn new() -> Self {
        let system = System::new();
        system.init_logger_with_default_filter("gwasm=warn,gtest=warn,sails=warn");
        for who in [
            ADMIN, OWNER, AGENT, STRANGER, OWNER_2, AGENT_2, PROVIDER, PROVIDER_2,
        ] {
            system.mint_to(who, 1_000_000 * VARA);
        }
        let code_id = system.submit_code(uzoza_rail::WASM_BINARY);
        let env = GtestEnv::new(system, ADMIN.into());
        let program = env
            .deploy::<UzozaRailClientProgram>(code_id, b"uzoza".to_vec())
            .new(VAULT_CAP)
            .await
            .expect("deploy");
        let program_id = program.id();
        let base_balance = env.system().balance_of(program_id);
        Self {
            env,
            code_id,
            program_id,
            base_balance,
        }
    }

    /// Deploys another program to act as a payee. Programs cannot run on
    /// the zero gas the rail sends value with, so value sent to it bounces.
    pub async fn deploy_program_payee(&self, salt: &[u8]) -> ActorId {
        self.env
            .deploy::<UzozaRailClientProgram>(self.code_id, salt.to_vec())
            .new(VAULT_CAP)
            .await
            .expect("deploy payee program")
            .id()
    }

    /// The rail as seen by `who`.
    pub fn as_(&self, who: u64) -> Rail {
        Actor::new(self.env.clone().with_actor_id(who.into()), self.program_id)
    }

    pub fn balance(&self, who: u64) -> u128 {
        self.env.system().balance_of(ActorId::from(who))
    }

    /// The program's balance above what it held at deploy.
    pub fn program_balance(&self) -> u128 {
        self.env.system().balance_of(self.program_id) - self.base_balance
    }

    pub fn block(&self) -> u32 {
        self.env.system().block_height()
    }

    /// Advances the chain by `n` blocks, processing messages.
    pub fn skip_blocks(&self, n: u32) {
        for _ in 0..n {
            self.env.run_next_block();
        }
    }

    /// Advances the chain by `n` blocks quickly. Only use when no message is
    /// waiting to be processed.
    pub fn fast_forward(&self, n: u32) {
        self.env.system().run_scheduled_tasks(n);
    }

    /// Asserts the core invariant: what the program owes equals what it holds.
    pub async fn assert_solvent(&self) {
        let owed = self.as_(STRANGER).admin().total_owed().query().unwrap();
        assert_eq!(
            owed,
            self.program_balance(),
            "total_owed != program balance"
        );
    }

    /// Opens a vault for `owner` holding `amount`.
    pub async fn vault_for(&self, owner: u64, amount: u128) -> u64 {
        self.as_(owner)
            .vault()
            .create_vault()
            .with_value(amount)
            .await
            .unwrap()
            .unwrap()
    }

    /// Grants `agent` a mandate on `vault_id`.
    pub async fn grant(&self, vault_id: u64, agent: u64, terms: MandateTerms) {
        self.as_(OWNER)
            .mandate()
            .grant(vault_id, agent.into(), terms)
            .await
            .unwrap()
            .unwrap();
    }

    /// Mandate terms with generous caps, paying `payees`, valid for 1,000 blocks.
    pub fn terms(&self, payees: &[u64]) -> MandateTerms {
        MandateTerms {
            per_payment_cap: 5 * VARA,
            period_cap: 20 * VARA,
            period_blocks: 100,
            lifetime_cap: 1_000 * VARA,
            expires_at: self.block() + 1_000,
            payees: payees.iter().map(|p| ActorId::from(*p)).collect(),
        }
    }
}

pub fn call_ref(n: u64) -> H256 {
    let mut b = [0u8; 32];
    b[24..].copy_from_slice(&n.to_be_bytes());
    H256::from(b)
}
