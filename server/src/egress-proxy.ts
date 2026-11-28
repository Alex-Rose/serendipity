// The only way out for the capture browser. Chromium is launched with this as
// its proxy, so every connection a captured page makes goes through here: the
// page itself, every redirect hop, subresources, popups, WebSockets and
// service-worker fetches. For each one, the proxy resolves the host itself,
// refuses it if any of its addresses is private (loopback, LAN, link-local,
// cloud metadata...), and connects to the exact address it checked, so a DNS
// answer that changes between the check and the connection can't get through.
//
// Playwright's request routing alone can't do this: it doesn't see redirect
// hops, WebSockets or service workers, and Chromium does its own DNS lookup.
//
// It listens on 127.0.0.1 only, on a random port. Pages can't reach it
// directly: a request to 127.0.0.1 from a page goes through the proxy too, and
// is refused as private.

import http from "node:http";
import net from "node:net";
import type { AddressInfo } from "node:net";
import { publicAddress } from "./capture.ts";

// Headers meant for the proxy, or for one connection only: not forwarded.
const HOP_BY_HOP = new Set([
  "connection",
  "keep-alive",
  "proxy-connection",
  "proxy-authorization",
  "proxy-authenticate",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
]);

function forwardHeaders(headers: http.IncomingHttpHeaders, host: string): http.OutgoingHttpHeaders {
  const out: http.OutgoingHttpHeaders = {};
  for (const [name, value] of Object.entries(headers)) if (!HOP_BY_HOP.has(name) && value !== undefined) out[name] = value;
  out.host = host;
  return out;
}

/** "host:port" or "[v6]:port" from a CONNECT request. */
function parseAuthority(authority: string): { host: string; port: number } | null {
  const match = /^(\[[^\]]+\]|[^:]+):(\d{1,5})$/.exec(authority);
  const port = match ? Number(match[2]) : 0;
  return match && port > 0 && port < 65536 ? { host: match[1]!, port } : null;
}

type Resolve = (hostname: string) => Promise<string | null>;

/** Plain http:// requests, which arrive with the full URL. */
async function forward(resolve: Resolve, req: http.IncomingMessage, res: http.ServerResponse): Promise<void> {
  let target: URL;
  try {
    target = new URL(req.url ?? "");
  } catch {
    res.writeHead(400).end();
    return;
  }
  const address = target.protocol === "http:" ? await resolve(target.hostname) : null;
  if (!address) {
    res.writeHead(403).end();
    return;
  }
  const upstream = http.request(
    {
      host: address,
      port: Number(target.port || 80),
      method: req.method,
      path: `${target.pathname}${target.search}`,
      headers: forwardHeaders(req.headers, target.host),
      setHost: false,
      agent: false,
    },
    (response) => {
      const headers = Object.fromEntries(Object.entries(response.headers).filter(([name]) => !HOP_BY_HOP.has(name)));
      res.writeHead(response.statusCode ?? 502, headers);
      response.pipe(res);
    },
  );
  upstream.on("error", () => (res.headersSent ? res.destroy() : res.writeHead(502).end()));
  req.pipe(upstream);
}

/** https:// and WebSockets: a tunnel to host:port. */
async function tunnel(resolve: Resolve, req: http.IncomingMessage, client: net.Socket, head: Buffer): Promise<void> {
  client.on("error", () => client.destroy());
  const authority = parseAuthority(req.url ?? "");
  const address = authority ? await resolve(authority.host) : null;
  if (!authority || !address) {
    client.end("HTTP/1.1 403 Forbidden\r\n\r\n");
    return;
  }
  const upstream = net.connect(authority.port, address, () => {
    client.write("HTTP/1.1 200 Connection Established\r\n\r\n");
    if (head.length) upstream.write(head);
    upstream.pipe(client);
    client.pipe(upstream);
  });
  upstream.on("error", () => (client.writable ? client.end("HTTP/1.1 502 Bad Gateway\r\n\r\n") : client.destroy()));
  client.on("close", () => upstream.destroy());
}

/**
 * Creates the proxy server. `resolve` returns the address to connect to for a
 * host, or null to refuse it (tests swap it out).
 */
export function createEgressProxy(resolve: Resolve = publicAddress): http.Server {
  const server = http.createServer((req, res) => void forward(resolve, req, res));
  server.on("connect", (req: http.IncomingMessage, client: net.Socket, head: Buffer) => void tunnel(resolve, req, client, head));
  server.on("clientError", (_err, socket) => socket.destroy());
  return server;
}

/** Starts `server` on a random local port and returns its address for Chromium. */
export function listenLocally(server: http.Server): Promise<string> {
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      server.unref();
      resolve(`http://127.0.0.1:${(server.address() as AddressInfo).port}`);
    });
  });
}

let started: Promise<string> | undefined;

/** Starts the proxy (once) and returns its address for Chromium, e.g. "http://127.0.0.1:41234". */
export function egressProxy(): Promise<string> {
  started ??= listenLocally(createEgressProxy());
  return started;
}
