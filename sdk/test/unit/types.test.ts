import { describe, expect, it } from 'vitest';
import { toConfig, toPayOutcome, toTab, toVault } from '../../src/types.js';

// Shapes as polkadot's toJSON produces them: u64/u128 as hex, u32 as numbers.
const receiptJson = {
  id: '0x0000000000000007',
  kind: 'Pay',
  vault_id: '0x0000000000000001',
  tab_id: null,
  agent: '0x' + '11'.repeat(32),
  payee: '0x' + '22'.repeat(32),
  amount: '0x000000000000000000000002540be400',
  call_ref: '0x' + 'ab'.repeat(32),
  block: 1234,
};

describe('mappers', () => {
  it('maps a paid outcome to exact numbers', () => {
    const out = toPayOutcome({ paid: receiptJson });
    expect(out.status).toBe('paid');
    if (out.status !== 'paid') return;
    expect(out.receipt).toEqual({
      id: 7n,
      kind: 'Pay',
      vaultId: 1,
      tabId: null,
      agent: receiptJson.agent,
      payee: receiptJson.payee,
      amount: 10_000_000_000n,
      callRef: receiptJson.call_ref,
      block: 1234,
    });
  });

  it('maps a bounced outcome', () => {
    expect(toPayOutcome({ Bounced: { amount: '0x000000000000000000000000000003e8' } })).toEqual({
      status: 'bounced',
      amount: 1000n,
    });
  });

  it('keeps u128 values beyond 2^53 exact', () => {
    const huge = 2n ** 100n + 1n;
    const v = toVault(3, { owner: '0x' + '33'.repeat(32), balance: '0x' + huge.toString(16).padStart(32, '0'), reserved: 0, in_flight: '0x0' });
    expect(v).toEqual({ id: 3, owner: '0x' + '33'.repeat(32), balance: huge, reserved: 0n, inFlight: 0n });
  });

  it('maps config and tabs', () => {
    const c = toConfig({
      admin: null,
      pending_admin: '0x' + '44'.repeat(32),
      paused: false,
      vault_cap: '0xffffffffffffffffffffffffffffffff',
      max_payees: 32,
      max_vaults_per_owner: 16,
      max_agents_per_vault: 16,
      max_receipts_per_vault: 128,
      max_open_tabs_per_vault: 16,
      receipt_retention_blocks: 28800,
    });
    expect(c.vaultCap).toBe(2n ** 128n - 1n);
    expect(c.admin).toBeNull();
    const t = toTab('0x0000000000000002', {
      vault_id: '0x0000000000000001', opener: '0x' + '11'.repeat(32), provider: '0x' + '22'.repeat(32),
      limit: '0x1', per_draw_cap: '0x1', drawn: '0x0', paid: '0x0', opened_at: 5, expires_at: 99, auto_close: true,
    });
    expect(t.id).toBe(2);
    expect(t.autoClose).toBe(true);
  });
});
