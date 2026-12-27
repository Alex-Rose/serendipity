#!/usr/bin/env node
// serendipity-fill: makes the previews a serendipity server couldn't, on your
// own computer, and uploads them to your page.
//
// The server saves a link without a preview when the page can't be loaded
// there, often because the site showed it a bot check. Here the page opens in
// a browser on your desktop: when a bot check comes up, a window opens for you
// to solve it, and the preview is made once you have.

import { createInterface } from "node:readline/promises";
import { Command } from "commander";
import { capturePage } from "./capture.js";
import { buildRecord } from "./record.js";
import { screenshotThumbnail, screenshotWebp } from "./screenshot.js";
import { needsPreview, type OwnedLink, type PreviewUpload, ServerApi, ServerError } from "./server-api.js";

// The server's limits (server/src/links/upload.rs), and the sizes it makes.
const THUMBNAIL_WIDTH = 400;
const THUMBNAIL_MAX = 100 * 1024;
const SCREENSHOT_WIDTH = 1280;
const SCREENSHOT_MAX = 4 * 1024 * 1024;

interface Options {
  username?: string;
  all?: boolean;
  dryRun?: boolean;
  visible?: boolean;
  screenshot: boolean;
  timeout: string;
  interactiveTimeout: string;
}

/** Reads a password without showing it. From a pipe, reads the first line. */
async function askPassword(prompt: string): Promise<string> {
  const { stdin, stderr } = process;
  if (!stdin.isTTY) {
    const lines = createInterface({ input: stdin });
    for await (const line of lines) return line;
    return "";
  }
  stderr.write(prompt);
  stdin.setRawMode(true);
  stdin.resume();
  stdin.setEncoding("utf8");
  return new Promise((resolve) => {
    let password = "";
    const onData = (chunk: string) => {
      for (const char of chunk) {
        if (char === "\r" || char === "\n") {
          stdin.off("data", onData);
          stdin.setRawMode(false);
          stdin.pause();
          stderr.write("\n");
          resolve(password);
          return;
        }
        if (char === "\u0003") {
          stderr.write("\n");
          process.exit(130);
        }
        if (char === "\u007f" || char === "\b") password = password.slice(0, -1);
        else password += char;
      }
    };
    stdin.on("data", onData);
  });
}

/** Loads the page here, and makes what the server needs from it. */
async function makePreview(link: OwnedLink, opts: Options): Promise<PreviewUpload> {
  const page = await capturePage(link.url, {
    width: 1920,
    height: 1080,
    timeoutMs: Number(opts.timeout),
    interactiveFallback: true,
    interactiveTimeoutMs: Number(opts.interactiveTimeout),
    visible: opts.visible,
  });
  if (!page) throw new Error("the page was turned down"); // Only with shouldExtract, which isn't used here.

  const thumbnail = await screenshotThumbnail(page.screenshotPng, THUMBNAIL_WIDTH);
  // The data URI is a third bigger than the picture.
  if ((thumbnail.length * 3) / 4 > THUMBNAIL_MAX) throw new Error("the thumbnail came out too big to upload");
  const record = buildRecord({
    meta: page.meta,
    classification: page.classification,
    details: page.details,
    screenshot: thumbnail,
    screenshotName: "",
  });

  let screenshot: string | undefined;
  if (opts.screenshot) {
    const webp = await screenshotWebp(page.screenshotPng, SCREENSHOT_WIDTH);
    if (webp.length <= SCREENSHOT_MAX) screenshot = webp.toString("base64");
    else console.error("  The screenshot is too big to upload; sending just the thumbnail.");
  }

  return {
    title: record.title,
    description: record.description,
    category: record.category,
    metadata: record.metadata,
    thumbnail,
    screenshot,
  };
}

const program = new Command();

program
  .name("serendipity-fill")
  .description(
    "Makes the link previews your serendipity server couldn't, in a browser on this computer, and uploads them.\n" +
      "When a site shows a bot check, a browser window opens for you to solve it.",
  )
  .argument("<server>", "the server's address, e.g. https://links.example.com")
  .option("-u, --username <name>", "your username (or set SERENDIPITY_USERNAME)")
  .option("-a, --all", "make previews for every link, not just those without one")
  .option("-n, --dry-run", "list the links that would get a preview, and stop")
  .option("--visible", "always open pages in a visible window, for bot checks that aren't noticed")
  .option("--no-screenshot", "upload just the thumbnail, not the full-size screenshot")
  .option("--timeout <ms>", "how long a page may take to load", "30000")
  .option("--interactive-timeout <ms>", "how long to wait for you to solve a bot check", "300000")
  .addHelpText(
    "after",
    "\nThe password is asked for, or read from SERENDIPITY_PASSWORD.\n" +
      "Titles and descriptions you typed on the server are kept.",
  )
  .action(async (serverArg: string, opts: Options) => {
    let server: URL;
    try {
      server = new URL(serverArg);
      if (server.protocol !== "https:" && server.protocol !== "http:") throw new Error();
    } catch {
      console.error(`Not a server address: ${serverArg}. It should start with https://`);
      process.exit(1);
    }
    const local = ["localhost", "127.0.0.1", "[::1]"].includes(server.hostname);
    if (server.protocol === "http:" && !local) {
      console.error("Warning: this sends your password without encryption. Use https:// if the server has it.");
    }

    const username = opts.username ?? process.env.SERENDIPITY_USERNAME;
    if (!username) {
      console.error("Pass --username, or set SERENDIPITY_USERNAME.");
      process.exit(1);
    }
    const password = process.env.SERENDIPITY_PASSWORD ?? (await askPassword(`Password for ${username}: `));

    const api = new ServerApi(server);
    try {
      await api.login(username, password);
    } catch (err) {
      console.error(`Can't log in: ${(err as Error).message}`);
      process.exit(1);
    }

    let failures = 0;
    try {
      const links = (await api.links()).filter((link) => (opts.all ? !link.pending : needsPreview(link)));
      if (links.length === 0) {
        console.error(opts.all ? "No links to make previews for." : "Every link has a preview already.");
        return;
      }
      if (opts.dryRun) {
        for (const link of links) console.log(link.url);
        console.error(`${links.length} link${links.length === 1 ? "" : "s"} would get a preview.`);
        return;
      }

      for (const [i, link] of links.entries()) {
        console.error(`[${i + 1}/${links.length}] ${link.url}`);
        try {
          const updated = await api.uploadPreview(link.id, await makePreview(link, opts));
          console.error(`  Done: ${updated.title || "(no title)"}`);
        } catch (err) {
          failures++;
          const message = err instanceof Error ? err.message.split("\n")[0] : String(err);
          console.error(`  Failed: ${message}`);
          // Logged out, or the server is gone: the rest would fail the same way.
          if (err instanceof ServerError && (err.status === 401 || err.status === 0)) break;
        }
      }
      console.error(
        `Done: ${links.length - failures} of ${links.length} updated${failures ? `, ${failures} failed` : ""}.`,
      );
    } catch (err) {
      failures++;
      console.error(`Failed: ${(err as Error).message}`);
    } finally {
      await api.logout().catch(() => {});
    }
    if (failures > 0) process.exitCode = 1;
  });

program.parseAsync();
