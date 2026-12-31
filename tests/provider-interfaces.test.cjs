'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const crypto = require('node:crypto');
const source = path => fs.readFileSync(require.resolve('../' + path),'utf8');

test('packaged providers advertise their own score policies and link parsers', async () => {
  const plugins = [];
  for (const item of JSON.parse(source('plugin/index.json')).plugins) {
    if (!['nh','jm','ht'].includes(item.id)) continue;
    const context = { eh: {} };
    const script = source('plugin/' + item.entry);
    const info = JSON.parse(source('plugin/' + item.manifest));
    const sha = crypto.createHash('sha256').update(script).digest('hex');
    assert.equal(item.sha256,sha);
    assert.equal(info.sha256,sha);
    assert.equal(item.size,Buffer.byteLength(script)+item.nativeLibs.reduce((n,lib)=>n+lib.size,0));
    assert.equal(info.size,item.size);
    vm.runInNewContext(script,context);
    const manifest = context.plugin.manifest();
    assert.equal(manifest.metadata.version,item.version);
    const policy = manifest.capabilities.community.popularity;
    assert.equal(policy.minimum,200);
    assert.equal(policy.field,({nh:'favorites',jm:'likes',ht:'estimatedLikes'})[item.id]);
    assert.deepEqual(Array.from(policy.relaxed || []),item.id==='nh'?[]:[100,0]);
    plugins.push(context.plugin);
  }
  assert.equal(plugins.length,3);
  const ctx = {
    window:{ProviderRegistry:{ids:()=>['ht','jm','nh','new-site']}},
    document:{getElementById:()=>({addEventListener(){}})},
    api:async (path,opts)=>{
      assert.equal(path,'/providers/parse-link');
      for (const plugin of plugins) {
        const link = plugin.invoke({method:'parse_link',params:{input:opts.body.text}});
        if (link) return {matched:true,pasteKey:link.providerId+'-'+link.gid+(link.isChapter?'-photo':'')};
      }
      return {matched:false};
    },
  };
  vm.runInNewContext(source('public/clipboard.js'),ctx);
  const result = await ctx.pastedLinks('nhentai.net/g/12/?p=345 https://hitomi.la/reader/34.html JM56 18comic.vip/photo/78');
  assert.deepEqual(Array.from(result),['nh-12','ht-34','jm-56','jm-78-photo']);
  assert.deepEqual(Array.from(ctx.parsePasteEntry('new-site-42')),['new-site','42',undefined]);
  assert.equal(ctx.pasteEntries('#/paste/missing-42'),null);
});
