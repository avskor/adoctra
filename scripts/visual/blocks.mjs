// Browser side of the preview probe; scripts/preview_probe.py owns the corpus
// and the comparison. Input: a JSON job file
//   { "pages": [{ "id", "html" }], "viewports": [{ "name", "width", "height" }], "jobs": 4 }
// Output (stdout): one JSON object per page and viewport,
//   { "id", "viewport", "content_height", "blocks": [{ "start", "end", "tag", "x", "y", "width", "height" }] }
// then { "browser": "<version>" }.
//
// A block is an element with `data-source-start` (the preview marks each
// block's first element with its source range); its box is in CSS pixels
// from the page's top left, like preview-probe's. Pages load offline: any
// request that is not a file: or data: URL is aborted.
import { chromium } from 'playwright-core';
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

function extract() {
  const round = (v) => Math.round(v * 10) / 10;
  const blocks = [...document.querySelectorAll('[data-source-start]')].map((el) => {
    // Closed details can retain a layout box for skipped descendants.
    const box = el.checkVisibility() ? el.getBoundingClientRect() : new DOMRect();
    return {
      start: Number(el.dataset.sourceStart),
      end: Number(el.dataset.sourceEnd),
      tag: el.tagName.toLowerCase(),
      x: round(box.x + window.scrollX),
      y: round(box.y + window.scrollY),
      width: round(box.width),
      height: round(box.height),
    };
  });
  return { content_height: round(document.documentElement.scrollHeight), blocks };
}

async function measure(browser, file, viewport) {
  const context = await browser.newContext({
    viewport: { width: viewport.width, height: viewport.height },
    deviceScaleFactor: 1,
    colorScheme: 'light',
    reducedMotion: 'reduce',
    locale: 'en-US',
    timezoneId: 'UTC',
  });
  await context.route('**/*', (route) => {
    const url = route.request().url();
    return url.startsWith('file:') || url.startsWith('data:') ? route.continue() : route.abort();
  });
  const page = await context.newPage();
  await page.goto(pathToFileURL(file).href, { waitUntil: 'load' });
  await page.evaluate(() => document.fonts.ready);
  const result = await page.evaluate(extract);
  await context.close();
  return result;
}

async function main() {
  const job = JSON.parse(readFileSync(process.argv[2], 'utf8'));
  const launch = () => chromium.launch(process.env.CHROME
    ? { executablePath: process.env.CHROME, headless: true }
    : { channel: 'chrome', headless: true });
  const queue = job.pages.flatMap((page) => job.viewports.map((viewport) => ({ page, viewport })));
  const browsers = await Promise.all(Array.from({ length: job.jobs || 4 }, launch));
  const worker = async (browser) => {
    for (let task; (task = queue.shift());) {
      const { page, viewport } = task;
      try {
        const result = await measure(browser, page.html, viewport);
        process.stdout.write(JSON.stringify({ id: page.id, viewport: viewport.name, ...result }) + '\n');
      } catch (error) {
        process.stdout.write(JSON.stringify({ id: page.id, viewport: viewport.name, error: String(error) }) + '\n');
      }
    }
  };
  await Promise.all(browsers.map(worker));
  process.stdout.write(JSON.stringify({ browser: browsers[0].version() }) + '\n');
  await Promise.all(browsers.map((browser) => browser.close()));
}

main().catch((error) => {
  console.error(error);
  process.exit(2);
});
