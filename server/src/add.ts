// "Add a link" addresses: each person can get a secret /add/<token> address
// that opens a page for saving a link without logging in, e.g. from a phone
// or another browser. Links added there are saved right away and captured in
// the background (see queue.ts).
//
// The token is separate from the page's three-word address, so people who can
// see a page can't add to it. Anyone with the add address can, so it can be
// replaced with a new one, which stops the old one working.

import { randomBytes } from "node:crypto";
import { Router } from "express";
import { ObjectId } from "mongodb";
import { urlKey } from "serendipity-extractor";
import { requireUser } from "./auth.ts";
import { config } from "./config.ts";
import { isDuplicateKey, type Link, links, type User, users } from "./db.ts";
import { bareRecord, checkNewUrl, withAddReservation } from "./links.ts";
import { wakeQueue } from "./queue.ts";

/** 192 random bits, as 32 base64url characters. */
export const ADD_TOKEN = /^[A-Za-z0-9_-]{32}$/;
const newToken = () => randomBytes(24).toString("base64url");

export async function userByAddToken(token: string): Promise<User | null> {
  return ADD_TOKEN.test(token) ? users().findOne({ addToken: token }) : null;
}

async function setToken(user: User, replace: boolean): Promise<string> {
  if (user.addToken && !replace) return user.addToken;
  const addToken = newToken();
  // Without `replace`, only fill it in if another request hasn't just done so.
  const filter = replace ? { _id: user._id } : { _id: user._id, addToken: { $exists: false } };
  const updated = await users().findOneAndUpdate(filter, { $set: { addToken } }, { returnDocument: "after" });
  return updated?.addToken ?? (await users().findOne({ _id: user._id }))!.addToken!;
}

// ---------- For the signed-in owner: /api/add-address ----------

export const addAddressRoutes = Router();
addAddressRoutes.use(requireUser);

addAddressRoutes.get("/", async (req, res) => {
  res.json({ token: await setToken(req.user!, false) });
});

addAddressRoutes.post("/replace", async (req, res) => {
  res.json({ token: await setToken(req.user!, true) });
});

// ---------- From the add page, no session: /api/add/:token ----------

export const addRoutes = Router();

// Knowing the token is what lets you add: it's 192 random bits, so it can't be
// guessed. Adding is limited per page (LIMITS in links.ts), not per IP address.
addRoutes.post("/:token", async (req, res) => {
  const user = await userByAddToken(String(req.params.token));
  if (!user) {
    res.status(404).json({ error: "This address doesn't work any more. Get the current one from your links page." });
    return;
  }
  await withAddReservation(user._id, res, async () => {
    const checked = await checkNewUrl(user._id, req.body?.url);
    if ("error" in checked) {
      res.status(checked.status).json({ error: checked.error });
      return;
    }

    const link: Link = {
      ...bareRecord(checked.url),
      _id: new ObjectId(),
      userId: user._id,
      urlKey: urlKey(checked.url),
      dateAdded: new Date(),
      ...(config.capture ? { captureStatus: "queued" as const } : {}),
    };
    try {
      await links().insertOne(link);
    } catch (err) {
      if (!isDuplicateKey(err)) throw err;
      res.status(409).json({ error: "That link is already on your page." });
      return;
    }
    wakeQueue();
    res.status(202).json({ url: link.url, queued: config.capture });
  });
});
