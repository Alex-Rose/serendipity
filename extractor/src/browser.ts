import type { Browser, Page } from "playwright";
import { chromium } from "playwright-extra";
import StealthPlugin from "puppeteer-extra-plugin-stealth";

chromium.use(StealthPlugin());

// Substrings seen in the title/body of bot-check interstitials (Cloudflare, etc).
const CHALLENGE_MARKERS = [
  "just a moment",
  "attention required",
  "checking your browser",
  "verify you are human",
  "please verify you are a human",
];

export interface LaunchedPage {
  browser: Browser;
  page: Page;
}

/**
 * Chromium flags that send all of the browser's traffic through `proxy`,
 * including to localhost (which Chromium otherwise connects to directly), and
 * keep WebRTC from making its own UDP connections around it.
 */
function proxyArgs(proxy: string | undefined): string[] {
  if (!proxy) return [];
  return [
    `--proxy-server=${proxy}`,
    "--proxy-bypass-list=<-loopback>",
    "--force-webrtc-ip-handling-policy",
    "--webrtc-ip-handling-policy=disable_non_proxied_udp",
  ];
}

export async function launchStealthPage(
  width: number,
  height: number,
  headless: boolean,
  proxy?: string,
): Promise<LaunchedPage> {
  const browser: Browser = await chromium.launch({
    headless,
    args: ["--disable-blink-features=AutomationControlled", ...proxyArgs(proxy)],
  });
  const page: Page = await browser.newPage({ viewport: { width, height } });
  return { browser, page };
}

export async function looksLikeChallengePage(page: Page): Promise<boolean> {
  const title = (await page.title()).toLowerCase();
  if (CHALLENGE_MARKERS.some((marker) => title.includes(marker))) return true;

  return page.evaluate((markers: string[]) => {
    if (document.getElementById("challenge-running")) return true;
    if (document.querySelector('[class*="cf-browser-verification"]')) return true;
    const bodyText = (document.body?.innerText ?? "").slice(0, 500).toLowerCase();
    return markers.some((marker) => bodyText.includes(marker));
  }, CHALLENGE_MARKERS);
}

/** Polls until the challenge marker disappears (the user solved it) or the timeout elapses. */
export async function waitForChallengeToClear(page: Page, timeoutMs: number): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!(await looksLikeChallengePage(page))) return true;
    await page.waitForTimeout(1000);
  }
  return !(await looksLikeChallengePage(page));
}

async function navigate(page: Page, url: string, timeoutMs: number): Promise<void> {
  await page.goto(url, { waitUntil: "load", timeout: timeoutMs });
  // Best-effort: give the page a chance to settle (lazy images, late JS),
  // but many sites (ads, analytics beacons) never go fully network-idle.
  await page.waitForLoadState("networkidle", { timeout: 5000 }).catch(() => {});
}

export interface OpenPageOptions {
  width: number;
  height: number;
  timeoutMs: number;
  interactiveFallback: boolean;
  interactiveTimeoutMs: number;
  /**
   * Open the page in a visible window from the start, rather than only when a
   * bot check is detected, for checks that don't look like one. Default false.
   */
  visible?: boolean;
  /**
   * Called for the requests the page makes (navigations and subresources);
   * returning false blocks it. Playwright doesn't call it for redirect hops,
   * WebSockets or service-worker requests: use `proxy` to control those.
   */
  allowRequest?: (url: string) => boolean | Promise<boolean>;
  /**
   * An HTTP proxy, e.g. "http://127.0.0.1:8080", for every connection the
   * browser makes, localhost included. Unlike allowRequest, it also sees
   * redirect hops, WebSockets and service-worker requests, so a server can
   * use it to enforce which addresses pages may reach.
   */
  proxy?: string;
}

async function guardRequests(page: Page, allowRequest: OpenPageOptions["allowRequest"]): Promise<void> {
  if (!allowRequest) return;
  await page.route("**/*", async (route) => {
    const allowed = await Promise.resolve(allowRequest(route.request().url())).catch(() => false);
    await (allowed ? route.continue() : route.abort("blockedbyclient"));
  });
}

/**
 * Opens the URL headless with stealth evasions applied. If the page comes back
 * as a bot-check interstitial, either gives up (interactiveFallback: false) or
 * re-opens the same URL in a visible window and waits for a human to clear it.
 */
export async function openResolvedPage(url: string, opts: OpenPageOptions): Promise<LaunchedPage> {
  let launched = await launchStealthPage(opts.width, opts.height, !opts.visible, opts.proxy);
  // Any failure below (navigation error, timeout, unsolved challenge) must
  // close the browser, or it keeps the process alive.
  try {
    await guardRequests(launched.page, opts.allowRequest);
    await navigate(launched.page, url, opts.timeoutMs);
    if (!(await looksLikeChallengePage(launched.page))) return launched;

    if (opts.visible) {
      // Already in front of someone: wait for them to solve it.
      console.error("Bot-check detected — solve it in the browser window to continue...");
      if (!(await waitForChallengeToClear(launched.page, opts.interactiveTimeoutMs))) {
        throw new Error(`Timed out waiting for the challenge on "${url}" to be solved.`);
      }
      console.error("Challenge cleared, continuing...");
      return launched;
    }

    if (!opts.interactiveFallback) {
      throw new Error(
        `"${url}" looks like a bot-check page and stealth mode didn't get past it. ` +
          `Omit --no-interactive-fallback to solve it manually in a visible browser window.`,
      );
    }

    console.error("Bot-check detected — opening a visible browser window. Solve it there to continue...");
    await launched.browser.close();
    launched = await launchStealthPage(opts.width, opts.height, false, opts.proxy);
    await guardRequests(launched.page, opts.allowRequest);
    await navigate(launched.page, url, opts.timeoutMs);

    if (!(await waitForChallengeToClear(launched.page, opts.interactiveTimeoutMs))) {
      throw new Error(`Timed out waiting for the challenge on "${url}" to be solved.`);
    }
    console.error("Challenge cleared, continuing...");
    return launched;
  } catch (err) {
    await launched.browser.close().catch(() => {});
    throw err;
  }
}
