import { test } from "@playwright/test";
import { limitsWhatEachSlotSends } from "./demo.ts";

for (const mode of ["p2p", "sfu"] as const) {
  test(`nobody sends more than each slot's limit, ${mode}`, ({ browser }) => limitsWhatEachSlotSends(browser, mode));
}
