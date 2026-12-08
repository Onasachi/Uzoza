import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    // Chain calls in the e2e suite wait for blocks.
    testTimeout: 120_000,
    hookTimeout: 180_000,
    // The e2e tests share one deployed program and run in order.
    sequence: { concurrent: false },
  },
});
