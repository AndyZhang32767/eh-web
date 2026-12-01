'use strict';
// Pure HTML parsers for E-Hentai / ExHentai pages. Parsing approach follows EhViewer.
const cheerio = require('cheerio');

const GALLERY_URL_RE = /https?:\/\/(?:e-|ex)hentai\.org\/g\/(\d+)\/([0-9a-f]{10})\//;
const PAGE_URL_RE = /\/s\/([0-9a-f]{10})\/(\d+)-(\d+)/;

function text($el) {
  return $el.text().replace(/\s+/g, ' ').trim();
}

// Extract a "next/prev" cursor (e.g. ?next=123) from a pager link.
function cursorFrom(href, key) {
  if (!href) return null;
  try {
    const u = new URL(href, 'https://e-hentai.org/');
    return u.searchParams.get(key);
  } catch {
    return null;
  }
}

/**
 * Parse a gallery list page (home / search / watched / popular / favorites).
 * Only gid/token pairs + pagination are extracted here; metadata comes from the gdata API,
 * which is stable across all display modes (minimal / compact / extended / thumbnail).
 */
function parseList(html) {
  const $ = cheerio.load(html);
  const seen = new Set();
  const items = [];
  $('a[href]').each((_, a) => {
    const m = GALLERY_URL_RE.exec($(a).attr('href'));
    if (!m) return;
    const key = m[1];
    if (seen.has(key)) return;
    seen.add(key);
    items.push({ gid: Number(m[1]), token: m[2] });
  });

  const next = cursorFrom($('#unext').attr('href') || $('#dnext').attr('href'), 'next');
  const prev = cursorFrom($('#uprev').attr('href') || $('#dprev').attr('href'), 'prev');

  // Favorites page: category names live in .fp blocks
  const favCats = [];
  $('.nosel .fp').each((i, el) => {
    if (i >= 10) return;
    const name = text($(el).find('div').last());
    const count = text($(el).find('div').first());
    favCats.push({ index: i, name, count });
  });

  let notice = null;
  const ido = $('.ido .searchtext, .searchtext').first();
  if (ido.length) notice = text(ido);
  if (!items.length) {
    const nores = $('.itg').text() || $('#iw').text() || '';
    if (/No hits found/i.test(nores) || /No unfiltered results/i.test(html)) notice = 'No hits found';
  }

  return { items, next, prev, favCats: favCats.filter((c) => c.name), notice };
}

// Turn a "background: url(X) -200px 0" style into structured sprite info.
function parseSpriteStyle(style) {
  if (!style) return null;
  const url = /url\(([^)]+)\)/.exec(style);
  if (!url) return null;
  const pos = /\)\s*(-?\d+)(?:px)?\s+(-?\d+)(?:px)?/.exec(style);
  const w = /width:\s*(\d+)px/.exec(style);
  const h = /height:\s*(\d+)px/.exec(style);
  return {
    url: url[1].replace(/['"]/g, ''),
    x: pos ? Number(pos[1]) : 0,
    y: pos ? Number(pos[2]) : 0,
    w: w ? Number(w[1]) : null,
    h: h ? Number(h[1]) : null,
  };
}

function parseGallery(html) {
  const $ = cheerio.load(html);
  if (!$('#gn').length) {
    const err = text($('.d p').first()) || text($('body')).slice(0, 200);
    throw new Error(err || 'Gallery not found');
  }

  const info = {};
  $('#gdd tr').each((_, tr) => {
    const k = text($(tr).find('.gdt1')).replace(/:$/, '');
    const v = text($(tr).find('.gdt2'));
    if (k) info[k] = v;
  });

  const tags = [];
  $('#taglist tr').each((_, tr) => {
    const ns = text($(tr).find('.tc')).replace(/:$/, '');
    const list = [];
    $(tr).find('td').last().find('div').each((__, d) => {
      const t = text($(d));
      if (!t) return;
      // gtw = weak, gtl = low-power/uncertain
      list.push({ name: t, weak: $(d).hasClass('gtw') });
    });
    tags.push({ namespace: ns || 'misc', tags: list });
  });

  const thumbs = [];
  $('#gdt a[href]').each((_, a) => {
    const m = PAGE_URL_RE.exec($(a).attr('href'));
    if (!m) return;
    const page = Number(m[3]);
    const div = $(a).find('div[style]').first();
    const img = $(a).find('img').first();
    let sprite = null;
    if (div.length) sprite = parseSpriteStyle(div.attr('style'));
    else if (img.length) sprite = { url: img.attr('src'), x: 0, y: 0, w: null, h: null };
    thumbs.push({ page, ptoken: m[1], title: div.attr('title') || img.attr('title') || '', sprite });
  });

  // Pager: highest ?p=N index tells the number of detail pages
  let pageCount = 1;
  $('table.ptt td a').each((_, a) => {
    const n = Number(text($(a)));
    if (Number.isFinite(n) && n > pageCount) pageCount = n;
  });
  const curPage = Number(text($('table.ptt td.ptds a'))) || 1;

  const comments = [];
  $('#cdiv .c1').each((_, c) => {
    const head = text($(c).find('.c3'));
    const score = text($(c).find('.c5 span'));
    // Plain text only: comment HTML is untrusted
    const body = $(c).find('.c6').html() || '';
    const plain = cheerio.load(`<div>${body.replace(/<br\s*\/?>/gi, '\n')}</div>`)('div').text().trim();
    comments.push({ head, score, text: plain });
  });

  const coverStyle = $('#gd1 div').attr('style') || '';
  const cover = (/url\(([^)]+)\)/.exec(coverStyle) || [])[1] || $('#gd1 img').attr('src') || null;

  const favText = text($('#favoritelink'));
  const favorited = !!favText && !/Add to Favorites/i.test(favText);

  const lengthMatch = /(\d+)\s+pages?/.exec(info.Length || '');
  const ratingMatch = /var average_rating = ([\d.]+)/.exec(html);

  return {
    title: text($('#gn')),
    titleJpn: text($('#gj')),
    category: text($('#gdc')),
    uploader: text($('#gdn a').first()) || text($('#gdn')),
    cover,
    info,
    pages: lengthMatch ? Number(lengthMatch[1]) : thumbs.length,
    rating: ratingMatch ? Number(ratingMatch[1]) : null,
    ratingCount: Number(text($('#rating_count'))) || 0,
    favorited,
    favoriteName: favorited ? favText : null,
    tags,
    thumbs,
    detailPageCount: pageCount,
    detailPage: curPage - 1,
    comments,
  };
}

function parseImagePage(html) {
  const $ = cheerio.load(html);
  const src = $('#img').attr('src');
  if (!src) {
    const msg = text($('body')).slice(0, 300);
    throw new Error(msg || 'Image not found');
  }
  const handler = $('#loadfail').attr('onclick') || $('a[onclick*="nl("]').first().attr('onclick') || '';
  const key = (source) => /\bnl\s*\(\s*(['"])([\w-]+)\1\s*\)/.exec(source)?.[2];
  const nl = key(handler) || key(html) || null;
  const fullHref = $('a[href*="/fullimg"]').attr('href') || null;
  return {
    src,
    nl,
    info: text($('#i4 div').first()),
    original: fullHref,
  };
}

/** Favorites popup (gallerypopups.php?act=addfav) — current category & note. */
function parseFavPopup(html) {
  const $ = cheerio.load(html);
  const cats = [];
  $('input[name="favcat"]').each((_, el) => {
    const v = $(el).attr('value');
    const label = text($(el).closest('div').parent()) || text($(el).parent());
    cats.push({ value: v, name: label, checked: $(el).is('[checked]') });
  });
  const note = $('textarea[name="favnote"]').text() || '';
  return { cats, note };
}

function parseMyTags(html) {
  const $ = cheerio.load(html);
  const outer = $('#usertags_outer');
  if (!outer.length) throw Object.assign(new Error('无法读取站点「我的标签」，请检查站点账号和访问权限'), { status: 502 });
  const sets = $('#tagset_outer select option').toArray().map((option) => ({
    id: $(option).attr('value'), name: text($(option)), selected: $(option).is('[selected]'),
  })).filter((set) => /^\d+$/.test(set.id || ''));
  const tags = [];
  outer.children('[id^="usertag_"]').each((_, row) => {
    const id = $(row).attr('id').slice(8);
    if (!/^[1-9]\d*$/.test(id)) return;
    const key = $(`#tagpreview_${id}`).attr('title');
    if (!key) return;
    const color = $(`#tagcolor_${id}`);
    tags.push({
      id, key,
      watched: $(`#tagwatch_${id}`).is('[checked]'), hidden: $(`#taghide_${id}`).is('[checked]'),
      color: color.val() || color.attr('placeholder') || '',
      weight: Number($(`#tagweight_${id}`).val() || 10),
    });
  });
  return { sets, tags, message: text($('#msg, div.d p').first()) };
}

module.exports = { parseList, parseGallery, parseImagePage, parseFavPopup, parseSpriteStyle, parseMyTags };
