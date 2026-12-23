const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function translations(language) {
  const context = {
    document: { documentElement: { dataset: { savedLang: language } }, readyState: 'loading', addEventListener() {} },
    MutationObserver: class { constructor(callback) { context.notify = callback; } },
    requestAnimationFrame() {},
  };
  vm.runInNewContext(fs.readFileSync(require.resolve('../public/i18n.js'), 'utf8') + '\nthis.api = i18n;', context);
  return context;
}

for (const language of ['zh-TW', 'en']) {
  test(language + ' translates setup controls and validation messages', () => {
    const { api } = translations(language);
    const setup = fs.readFileSync(require.resolve('../public/setup.js'), 'utf8');
    for (const [, text] of setup.matchAll(/'([^'\n]*[\u4e00-\u9fff][^'\n]*)'/g)) {
      if (['请输入 ', ' 之间的整数。', 'ExHentai：', '返回', '下一步'].includes(text)) continue;
      assert.notEqual(api.t(text), text, text);
    }
    for (const text of [
      '请输入 1–50 之间的整数。', '端口 8080 已被占用', '正在监听端口 8080',
      '证书和私钥文件合计最多 384 KiB。', '此密码已被使用，请换一个密码',
      '请输入有效的 Nhentai API Key', '下载目录不存在或无法写入',
      '请先上传站点证书和私钥', '隐藏 API Key', '未选择文件',
    ]) assert.notEqual(api.t(text), text, text);
    assert.ok(api.t('清除「测试名字」的阅读历史和搜索历史？').includes('测试名字'));
    assert.ok(api.t('主题保存失败：主题设置无效').includes(api.t('主题设置无效')));
  });

  test(language + ' refreshes an accessible label after toggling password visibility', () => {
    const { api, notify } = translations(language);
    const target = {
      label: '显示密码', closest() {}, matches() {}, hasAttribute() { return true; },
      getAttribute() { return this.label; }, setAttribute(_, value) { this.label = value; },
    };
    const update = () => notify([{ type: 'attributes', attributeName: 'aria-label', target }]);
    update();
    assert.equal(target.label, api.t('显示密码'));
    target.label = '隐藏密码';
    update();
    update();
    assert.equal(target.label, api.t('隐藏密码'));
  });
}
