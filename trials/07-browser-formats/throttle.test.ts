// Checks the CPU calibration search: on a machine whose benchmark score falls in proportion to the
// throttling rate, it must land on the rates that bring the score to the two target phones.
import { expect, test } from "bun:test";
import { calibrate, LOW_SCORE, MID_SCORE } from "./throttle";

test("finds the rates that match the mid-tier and low-tier phone scores", async () => {
  const machine = 4200; // score with no throttling
  const r = await calibrate(async (rate) => machine / rate);
  expect(r.actualScore).toBe(machine);
  expect(Math.abs(machine / r.mid! - MID_SCORE)).toBeLessThan(10);
  expect(Math.abs(machine / r.low! - LOW_SCORE)).toBeLessThan(10);
});

test("a machine slower than a mid-tier phone gets no mid-tier rate", async () => {
  const r = await calibrate(async (rate) => 800 / rate);
  expect(r.mid).toBeUndefined();
  expect(Math.abs(800 / r.low! - LOW_SCORE)).toBeLessThan(10);
});
