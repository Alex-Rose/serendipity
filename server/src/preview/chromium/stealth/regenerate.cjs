// Regenerates evasions.json from puppeteer-extra-plugin-stealth, which the
// Node.js server used (through playwright-extra) to look like a desktop Chrome.
//
//   npm install --no-save puppeteer-extra-plugin-stealth@2.11.2
//   node server/src/preview/chromium/stealth/regenerate.cjs node_modules/puppeteer-extra-plugin-stealth \
//     > server/src/preview/chromium/stealth/evasions.json
//
// It doesn't run the scripts: it gives each evasion a stand-in page and records
// the script that evasion would add to it. stealth.rs adds them in this order.
const path = require("node:path");

const root = process.argv[2];
const version = require(path.join(path.resolve(root), "package.json")).version;
// The plugin's own order. Left out: user-agent-override (done in Rust, as it's
// a browser command rather than a script), defaultArgs (browser.rs) and
// sourceurl (it only hides a marker that puppeteer adds to its own scripts).
const names = [
  "chrome.app", "chrome.csi", "chrome.loadTimes", "chrome.runtime", "iframe.contentWindow", "media.codecs",
  "navigator.hardwareConcurrency", "navigator.languages", "navigator.permissions", "navigator.plugins",
  "navigator.webdriver", "webgl.vendor", "window.outerdimensions",
];

let wrapper;
let utils;
const evasions = names.map((name) => {
  const added = [];
  const page = { evaluateOnNewDocument: async (fn, arg) => void added.push({ fn: fn.toString(), arg }) };
  require(path.resolve(root, "evasions", name))().onPageCreated(page);
  if (added.length !== 1) throw new Error(`${name} added ${added.length} scripts`);
  const [{ fn, arg }] = added;
  if (arg === undefined) return { name, script: `(${fn})();` };
  // Added through _utils/withUtils: the same wrapper and helpers for each.
  if ((wrapper ??= fn) !== fn) throw new Error(`${name}: another wrapper`);
  if (JSON.stringify((utils ??= arg._utilsFns)) !== JSON.stringify(arg._utilsFns)) throw new Error(`${name}: other utils`);
  return { name, main: arg._mainFunction, args: arg._args };
});

process.stdout.write(`${JSON.stringify({ source: `puppeteer-extra-plugin-stealth ${version}`, wrapper, utils, evasions }, null, 1)}\n`);
