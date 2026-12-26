// Runs inside the captured page. Returns text, so that nothing the page did to
// its own objects matters beyond this point; page_data.rs reads it.
(() => {
  const content = (selector) => document.querySelector(selector)?.getAttribute("content") ?? null;
  const jsonLd = [];
  for (const script of document.querySelectorAll('script[type="application/ld+json"]')) {
    try {
      jsonLd.push(JSON.parse(script.textContent ?? ""));
    } catch {
      // Malformed: skip it.
    }
  }
  const data = {
    title: document.title || null,
    ogTitle: content('meta[property="og:title"]'),
    description: content('meta[name="description"]'),
    ogDescription: content('meta[property="og:description"]'),
    author: content('meta[name="author"]') ?? content('meta[property="article:author"]'),
    published: content('meta[property="article:published_time"]'),
    modified: content('meta[property="article:modified_time"]'),
    jsonLd,
    bodyStart: (document.body?.innerText ?? "").slice(0, 500),
    hasChallenge: document.querySelector('#challenge-running, [class*="cf-browser-verification"]') !== null,
  };
  // An emoji cut in half is valid in JavaScript, but not in JSON elsewhere.
  return JSON.stringify(data, (_key, value) => (typeof value === "string" ? value.toWellFormed() : value));
})()
