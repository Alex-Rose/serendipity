// Background captures. A link added from its owner's "add a link" address is
// saved straight away with captureStatus "queued"; this worker then loads the
// page and fills in the title, description, category and screenshot.
//
// The queue lives in MongoDB, not in memory, so queued links survive a
// restart and several instances can share the work: each claims a link
// atomically. A claim that's been "running" for too long (the instance died
// mid-capture) is picked up again.
//
// It's processed slowly on purpose: one link at a time per instance, with a
// pause after each, so a flood of added links can't take over the server. The
// manage page's own captures don't wait for this queue.

import { urlKey } from "serendipity-extractor";
import { captureLink, deleteScreenshot } from "./capture.ts";
import { config } from "./config.ts";
import { isDuplicateKey, type Link, links } from "./db.ts";

/** Longer than any capture takes (30 s page load, plus waiting for a slot). */
const STALE_AFTER_MS = 10 * 60 * 1000;
/** Pause after each capture before starting the next. */
const DELAY_AFTER_MS = 5 * 1000;
/** With nothing to do, how often to look for work another instance queued, or that went stale. */
const POLL_MS = 15 * 1000;

let running = false;
/** Ends the current wait early: new work, or stopping. */
let wake: (() => void) | undefined;

const pause = (ms: number) =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, ms);
    wake = () => {
      clearTimeout(timer);
      resolve();
    };
  }).finally(() => (wake = undefined));

/** Claims the oldest queued (or stale) link, marking it running. */
async function claim(): Promise<Link | null> {
  const now = new Date();
  return links().findOneAndUpdate(
    {
      $or: [
        { captureStatus: "queued" },
        { captureStatus: "running", captureStartedAt: { $lt: new Date(now.getTime() - STALE_AFTER_MS) } },
      ],
    },
    { $set: { captureStatus: "running", captureStartedAt: now } },
    { sort: { dateAdded: 1 }, returnDocument: "after" },
  );
}

/** Keep the existing value if the person already filled it in while the link was queued. */
const unlessEdited = (field: "title" | "description", value: string) => ({
  $cond: [{ $eq: [`$${field}`, ""] }, { $literal: value }, `$${field}`],
});

async function captureQueued(link: Link): Promise<void> {
  const { _id, userId, url } = link;
  // Only finish a claim that's still ours: the link may have been removed, or
  // (after a very slow capture) claimed again as stale.
  const ours = { _id, captureStatus: "running" as const, captureStartedAt: link.captureStartedAt };
  const isKnown = async (candidate: string) =>
    (await links().countDocuments({ userId, urlKey: urlKey(candidate), _id: { $ne: _id } }, { limit: 1 })) > 0;

  const finish = () => links().updateOne(ours, { $unset: { captureStatus: "", captureStartedAt: "" } });
  // A duplicate is removed, unless the person already gave it a title or
  // description while it waited: then it stays, with just its URL.
  const removeDuplicate = async () => {
    const removed = await links().deleteOne({ ...ours, title: "", description: "" });
    if (removed.deletedCount === 0) await finish();
  };

  let record;
  try {
    record = await captureLink(url, userId, isKnown);
  } catch (err) {
    console.warn(`Capture failed for ${url}: ${err instanceof Error ? err.message.split("\n")[0] : err}`);
    // Keep the link with just its URL, as when adding it from the manage page.
    await finish();
    return;
  }

  // It redirected to a page that's already saved.
  if (record === "duplicate") {
    await removeDuplicate();
    return;
  }

  try {
    const result = await links().updateOne(ours, [
      {
        $set: {
          url: { $literal: record.url },
          urlKey: { $literal: urlKey(record.url) },
          title: unlessEdited("title", record.title),
          description: unlessEdited("description", record.description),
          category: { $literal: record.category },
          screenshotName: { $literal: record.screenshotName },
          screenshot: { $literal: record.screenshot },
          metadata: { $literal: record.metadata },
        },
      },
      { $unset: ["captureStatus", "captureStartedAt"] },
    ]);
    if (result.matchedCount === 0) await deleteScreenshot(record.screenshotName, userId);
  } catch (err) {
    await deleteScreenshot(record.screenshotName, userId);
    // The final URL was saved in the meantime: this one's a duplicate.
    if (!isDuplicateKey(err)) throw err;
    await removeDuplicate();
  }
}

async function work(): Promise<void> {
  while (running) {
    let link: Link | null = null;
    try {
      link = await claim();
      if (link) await captureQueued(link);
    } catch (err) {
      console.error("Capture queue:", err);
    }
    if (!running) break;
    if (link) {
      // Paced: new links don't cut this short.
      await new Promise((resolve) => setTimeout(resolve, DELAY_AFTER_MS));
    } else {
      await pause(POLL_MS);
    }
  }
}

/** Call after queueing a link, so an idle worker picks it up right away. */
export function wakeQueue(): void {
  wake?.();
}

export function startQueue(): void {
  if (!config.capture || running) return;
  running = true;
  void work();
}

export function stopQueue(): void {
  running = false;
  wake?.();
}
