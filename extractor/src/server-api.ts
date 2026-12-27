// A client for a serendipity server's JSON API (see server/README.md), for
// what serendipity-fill needs: logging in, listing links and uploading previews.

import type { LinkRecord } from "./types.js";

/** A link as its owner gets it from GET /api/links. */
export interface OwnedLink extends LinkRecord {
  id: string;
  /** Still waiting for the server's own capture. */
  pending: boolean;
}

/** The body of PUT /api/links/:id/preview. */
export interface PreviewUpload {
  title: string;
  description: string;
  category: string;
  metadata: Record<string, string>;
  /** "data:image/jpeg;base64,...", like a link record's `screenshot`. */
  thumbnail: string;
  /** The full-size screenshot file, base64-encoded. */
  screenshot?: string;
}

export class ServerError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

export class ServerApi {
  private cookie = "";

  constructor(private readonly server: URL) {}

  private async call<T>(method: string, path: string, body?: unknown): Promise<T> {
    let response: Response;
    try {
      response = await fetch(new URL(`/api${path}`, this.server), {
        method,
        headers: {
          ...(this.cookie ? { cookie: this.cookie } : {}),
          ...(body === undefined ? {} : { "content-type": "application/json" }),
        },
        body: body === undefined ? undefined : JSON.stringify(body),
        redirect: "error",
      });
    } catch (err) {
      const cause = err instanceof Error && err.cause instanceof Error ? `: ${err.cause.message}` : "";
      throw new ServerError(0, `Couldn't reach ${this.server.origin}${cause}`);
    }
    const session = response.headers.getSetCookie().find((cookie) => cookie.startsWith("sid="));
    if (session) this.cookie = session.split(";")[0]!;
    if (response.status === 204) return undefined as T;
    const data = await response.json().catch(() => undefined);
    if (!response.ok || data === undefined) {
      throw new ServerError(response.status, data?.error ?? `The server answered ${response.status}.`);
    }
    return data as T;
  }

  async login(username: string, password: string): Promise<void> {
    await this.call("POST", "/login", { username, password });
    if (!this.cookie) throw new ServerError(0, "The server didn't start a session.");
  }

  async logout(): Promise<void> {
    await this.call("POST", "/logout");
    this.cookie = "";
  }

  links(): Promise<OwnedLink[]> {
    return this.call("GET", "/links");
  }

  uploadPreview(id: string, preview: PreviewUpload): Promise<OwnedLink> {
    return this.call("PUT", `/links/${encodeURIComponent(id)}/preview`, preview);
  }
}

/** Links whose capture failed on the server: no picture, and not waiting for one. */
export const needsPreview = (link: OwnedLink) => link.screenshot === "" && !link.pending;
