const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const script = new vm.Script(fs.readFileSync(require.resolve('../public/apple.js'), 'utf8'));

function presentation(platform, userAgent, maxTouchPoints, ipc) {
  const dataset = { theme: 'oled-black', site: 'ex' };
  script.runInNewContext({
    document: { documentElement: { dataset } },
    navigator: { platform, userAgent, maxTouchPoints },
    window: { ipc },
  });
  assert.equal(dataset.theme, 'oled-black');
  assert.equal(dataset.site, 'ex');
  return dataset.apple;
}

test('Mac WebView and browser use separate presentations', () => {
  assert.equal(presentation('MacIntel', 'Macintosh', 0, {}), 'macos');
  assert.equal(presentation('MacIntel', 'Macintosh', 0), 'macos-web');
});

test('iOS layout includes iPadOS requesting a desktop site', () => {
  assert.equal(presentation('iPhone', 'iPhone', 5), 'ios-web');
  assert.equal(presentation('MacIntel', 'Macintosh', 5), 'ios-web');
});

test('Windows desktop bridge and non-Apple browsers retain the base presentation', () => {
  assert.equal(presentation('Win32', 'Windows', 0, {}), undefined);
  assert.equal(presentation('Linux armv8l', 'Android', 5), undefined);
  assert.equal(presentation('Linux x86_64', 'Linux', 0), undefined);
});
