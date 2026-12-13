#!/usr/bin/env python3
"""Builds the website's language pages from one template and one dictionary per language.

    python site/build.py            write docs/index.html (English) and docs/<lang>/index.html
    python site/build.py --check    only check: fail on a missing, stale or broken translation
    python site/build.py --units    print the template's English texts as a JSON object (a new
                                    language's dictionary starts from it)

Edit site/page.html (the page, its English copy and its markup), site/locales/<code>.json
(English text -> translation, the same idea as the app's locales/) or FACTS below, then run it
again. The pages in docs/ are output: never edit them by hand.

Template syntax:
  [[English text]]   a text to translate. Its dictionary key is the text with runs of whitespace
                     collapsed to one space. It may hold inline tags (<code>, <span>) and the two
                     forms below; a translation keeps the same tags and the same names.
  {=name}            a value of FACTS, formatted for the page's language (decimal mark, digit
                     groups, units), or a value of the page (lang, url, picker, ...).
  {#name:one|other}  the plural form for the number FACTS[name]. Each language lists the forms of
                     its CLDR categories in this order: one|other, or one|few|many|other for
                     Polish and Russian.

Uses only the Python 3 standard library.
"""
import json
import re
import sys
from datetime import date
from decimal import Decimal
from pathlib import Path

# ---------------------------------------------------------------- this site

SITE = 'https://chigocord.dev.ar/'

# Every measured number on the page lives here, once, and feeds every language: the comparison's
# multiples ("21x less"), cuts ("-95%") and bar lengths are worked out from the pairs below.
FACTS = {
    'version': '0.4.1',
    'zip_size': (12, 'MB'),      # the release zip
    # the comparison with the Discord app (section #compare and its footnote)
    'measured': date(2026, 12, 10),
    'ram_us': (82, 'MB'),        # Chigocord's private bytes a minute after opening
    'ram_them': (1690, 'MB'),    # the Discord app's, over its processes
    'disk_us': (25, 'MB'),       # chigocord.exe
    'disk_them': (524, 'MB'),    # Discord's app folder
    'procs_us': 1,
    'procs_them': 6,
    'threads_us': 14,
    'threads_them': 254,
    'open_s': (0.27, 's'),       # median of seven chigocord --bench runs: the last session on screen
    'connect_s': (1.4, 's'),     # and connected to Discord
    'discord_version': '1.0.9272',
}


def derive(f):
    """Values worked out from FACTS (none on this page)."""
    return {}


# The fonts of the page (Geist has Latin, Latin Extended and Cyrillic, so every language uses it).
FONTS = {
    'default': ('<link href="https://fonts.googleapis.com/css2?family=Geist:wght@400..700'
                '&family=Geist+Mono:wght@400..500&display=swap" rel="stylesheet">', ''),
}

# ---------------------------------------------------------------- languages (as the app lists them)

# code (html lang and hreflang), folder under docs/, name in itself, short name, og:locale
LANGS = [
    ('en', '', 'English', 'EN', 'en_US'),
    ('es', 'es', 'Español', 'ES', 'es_LA'),
    ('pt-BR', 'pt-br', 'Português do Brasil', 'PT', 'pt_BR'),
    ('fr', 'fr', 'Français', 'FR', 'fr_FR'),
    ('de', 'de', 'Deutsch', 'DE', 'de_DE'),
    ('it', 'it', 'Italiano', 'IT', 'it_IT'),
    ('pl', 'pl', 'Polski', 'PL', 'pl_PL'),
    ('ru', 'ru', 'Русский', 'RU', 'ru_RU'),
    ('tr', 'tr', 'Türkçe', 'TR', 'tr_TR'),
]
DEFAULT = 'en'

# decimal mark, digit group mark, smallest number that is grouped, percent pattern (CLDR)
NUMBERS = {
    'en': ('.', ',', 1000, '{}%'),
    'es': (',', '.', 10000, '{} %'),
    'pt-BR': (',', '.', 1000, '{}%'),
    'fr': (',', ' ', 1000, '{} %'),
    'de': (',', '.', 1000, '{} %'),
    'it': (',', '.', 1000, '{}%'),
    'pl': (',', ' ', 10000, '{}%'),
    'ru': (',', ' ', 1000, '{} %'),
    'tr': (',', '.', 1000, '%{}'),
}
# unit symbols as the apps write them in each language
UNITS = {'fr': {'MB': 'Mo'}, 'ru': {'MB': 'МБ', 's': 'с'}}

MONTHS = {
    'en': 'January February March April May June July August September October November December',
    'es': 'enero febrero marzo abril mayo junio julio agosto septiembre octubre noviembre diciembre',
    'pt-BR': 'janeiro fevereiro março abril maio junho julho agosto setembro outubro novembro dezembro',
    'fr': 'janvier février mars avril mai juin juillet août septembre octobre novembre décembre',
    'de': 'Januar Februar März April Mai Juni Juli August September Oktober November Dezember',
    'it': 'gennaio febbraio marzo aprile maggio giugno luglio agosto settembre ottobre novembre dicembre',
    'pl': 'stycznia lutego marca kwietnia maja czerwca lipca sierpnia września października listopada grudnia',
    'ru': 'января февраля марта апреля мая июня июля августа сентября октября ноября декабря',
    'tr': 'Ocak Şubat Mart Nisan Mayıs Haziran Temmuz Ağustos Eylül Ekim Kasım Aralık',
}
DATES = {
    'en': '{d} {m} {y}', 'es': '{d} de {m} de {y}', 'pt-BR': '{d} de {m} de {y}', 'fr': '{d} {m} {y}',
    'de': '{d}. {m} {y}', 'it': '{d} {m} {y}', 'pl': '{d} {m} {y}', 'ru': '{d} {m} {y} г.', 'tr': '{d} {m} {y}',
}
PLURAL_FORMS = {'pl': ('one', 'few', 'many', 'other'), 'ru': ('one', 'few', 'many', 'other')}

# texts the generator writes itself (the picker, and the kit's own controls, relabelled by lang.js)
EXTRA_UNITS = ['Language', 'Language: {name}', 'Show languages', 'Show {label} links', 'Pause animation', 'Play animation']

HERE = Path(__file__).resolve().parent
TEMPLATE = HERE / 'page.html'
LOCALES = HERE / 'locales'
DOCS = HERE.parent / 'docs'

UNIT_RE = re.compile(r'\[\[(.+?)\]\]', re.S)
VALUE_RE = re.compile(r'\{=([a-z_]+)\}')
PLURAL_RE = re.compile(r'\{#([a-z_]+):([^}]*)\}')
NAMED_RE = re.compile(r'\{[a-z_]+\}')
TAG_RE = re.compile(r'</?([a-zA-Z][a-zA-Z0-9]*)')


def key(text):
    return re.sub(r'\s+', ' ', text).strip()


# ---------------------------------------------------------------- numbers, dates and plurals

def digits(x):
    """A number as plain digits ('1646', '48.7', '0.27'), its integer part and its count of decimals."""
    d = Decimal(str(x))
    text = format(d, 'f')
    whole, _, frac = text.partition('.')
    return text, int(whole), len(frac)


def number(lang, x):
    dec, group, from_n, _ = NUMBERS[lang]
    text, whole, _ = digits(x)
    head, _, frac = text.partition('.')
    if whole >= from_n:
        head = f'{whole:,}'.replace(',', group)
    return head + (dec + frac if frac else '')


def unit(lang, sym):
    return UNITS.get(lang, {}).get(sym, sym)


def ratio(us, them):
    r = them / us
    r = round(r) if r >= 10 else round(r, 1)
    return int(r) if r == int(r) else r


def plural(lang, x):
    """The CLDR plural category of the number x in lang (cardinal)."""
    _, i, v = digits(x)
    n = float(x)
    if lang in ('en', 'de', 'it'):
        return 'one' if i == 1 and v == 0 else 'other'
    if lang in ('es', 'tr'):
        return 'one' if n == 1 else 'other'
    if lang in ('fr', 'pt-BR'):
        return 'one' if i in (0, 1) else 'other'
    if lang in ('ru', 'pl'):
        if v:
            return 'other'
        if (lang == 'ru' and i % 10 == 1 and i % 100 != 11) or (lang == 'pl' and i == 1):
            return 'one'
        if 2 <= i % 10 <= 4 and not 12 <= i % 100 <= 14:
            return 'few'
        return 'many'
    raise ValueError(f'no plural rule for {lang}')


def facts(lang):
    """FACTS formatted for lang, and the comparison's values worked out from its pairs."""
    raw = dict(FACTS)
    raw.update(derive({k: (v[0] if isinstance(v, tuple) else v) for k, v in FACTS.items()}))
    out, counts = {}, {}
    for name, v in raw.items():
        if isinstance(v, date):
            m = MONTHS[lang].split()[v.month - 1]
            out[name] = DATES[lang].format(d=v.day, m=m, y=v.year)
        elif isinstance(v, tuple):
            out[name] = number(lang, v[0]) + ' ' + unit(lang, v[1])
            counts[name] = v[0]
        elif isinstance(v, (int, float)):
            out[name] = number(lang, v)
            counts[name] = v
        else:
            out[name] = str(v)
    pct = NUMBERS[lang][3]
    for name in counts:
        if not name.endswith('_us') or name[:-3] + '_them' not in counts:
            continue
        base, us, them = name[:-3], counts[name], counts[name[:-3] + '_them']
        out[base + '_ratio'] = number(lang, ratio(us, them)) + '×'
        out[base + '_cut'] = '−' + pct.format(round((1 - us / them) * 100))
        out[base + '_bar'] = f'{80 * us / them:.1f}%'   # CSS, the same in every language
    return out, counts


# ---------------------------------------------------------------- the page's own blocks

GLOBE = ('<svg viewBox="0 0 16 16" aria-hidden="true"><g fill="none" stroke="currentColor" stroke-width="1.3">'
         '<circle cx="8" cy="8" r="6.4"/><path d="M1.6 8h12.8M8 1.6c-1.9 2-2.8 4.1-2.8 6.4s.9 4.4 2.8 6.4'
         'M8 1.6c1.9 2 2.8 4.1 2.8 6.4s-.9 4.4-2.8 6.4"/></g></svg>')
CHEV = ('<svg class="chev" viewBox="0 0 12 12" aria-hidden="true"><path d="M3 4.5l3 3 3-3" fill="none" '
        'stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>')
CHECK = ('<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.5 8.5l3 3 6-7" fill="none" stroke="currentColor" '
         'stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>')

REDIRECT = '''<script>
/* The first visit to / only: a browser that asks for one of the site's languages first goes to
   that page, unless a language was picked before (lang.js saves the pick). Crawlers stay on /. */
(function () {
  var pages = %s;
  if (navigator.webdriver || /bot|crawl|spider|slurp|preview|lighthouse|headless|inspect/i.test(navigator.userAgent)) return;
  try {
    var s = window.localStorage;
    if (s.getItem('lang') || s.getItem('lang-seen')) return;
    s.setItem('lang-seen', '1');
    if (s.getItem('lang-seen') !== '1') return;
  } catch (e) { return; }
  var asked = navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || ''];
  for (var i = 0; i < asked.length; i++) {
    var code = String(asked[i]).toLowerCase().split('-')[0];
    if (Object.prototype.hasOwnProperty.call(pages, code)) {
      if (pages[code]) location.replace(pages[code] + location.search + location.hash);
      return;
    }
  }
})();
</script>
'''


def href(from_folder, to_folder):
    """A relative link from one language's page to another's (folders are one level deep)."""
    up = '../' if from_folder else ''
    return up + (to_folder + '/' if to_folder else '') or './'


def links(folder, cls=''):
    out = []
    for code, to, name, _, _ in LANGS:
        cur = ' aria-current="true"' if to == folder else ''
        mark = CHECK if (cur and cls == 'menu') else ''
        out.append(f'<a href="{href(folder, to)}" hreflang="{code}" lang="{code}"{cur}>{name}{mark}</a>')
    return out


def blocks(code, folder, t):
    me = next(l for l in LANGS if l[0] == code)
    url = SITE + (folder + '/' if folder else '')
    alternates = [f'<link rel="alternate" hreflang="{c}" href="{SITE + (f + "/" if f else "")}">' for c, f, *_ in LANGS]
    alternates.append(f'<link rel="alternate" hreflang="x-default" href="{SITE}">')
    og = [f'<meta property="og:locale" content="{me[4]}">']
    og += [f'<meta property="og:locale:alternate" content="{l[4]}">' for l in LANGS if l[0] != code]
    font_link, font_css = FONTS.get(code, FONTS['default'])
    pages = {c.split('-')[0].lower(): (f + '/' if f else '') for c, f, *_ in LANGS}
    lang_label = t('Language')
    picker = (
        '      <details class="lang">\n'
        f'        <summary class="nav__link" aria-label="{t("Language: {name}").replace("{name}", me[2])}">'
        f'{GLOBE}<span aria-hidden="true">{me[3]}</span>{CHEV}</summary>\n'
        '        <div class="lang__menu">' + ''.join(links(folder, 'menu')) + '</div>\n'
        '      </details>')
    picker_item = (
        '      <div class="nav__item nav__item--lang">\n'
        f'        <a class="nav__link" href="#languages">{GLOBE}{me[2]}</a>\n'
        '        <div class="nav__menu"><div class="wrap grid"><div class="menu-col span-3">'
        f'<p class="t-label">{lang_label}</p>' + ''.join(links(folder)) + '</div></div></div>\n'
        '      </div>')
    footer = (
        '          <details class="lang lang--up" id="languages">'
        f'<summary aria-label="{t("Language: {name}").replace("{name}", me[2])}">{GLOBE}<span>{me[2]}</span>{CHEV}</summary>'
        '<div class="lang__menu">' + ''.join(links(folder, 'menu')) + '</div></details>')
    strings = {s: t(s) for s in ('Pause animation', 'Play animation', 'Show {label} links', 'Show languages')}
    strings_json = json.dumps(strings, ensure_ascii=False).replace('</', '<\\/')
    return {
        'lang': code,
        'url': url,
        'generated': '<!-- Generated by site/build.py from site/page.html and site/locales/: edit those, '
                     'then run python site/build.py -->',
        'redirect': REDIRECT % json.dumps(pages) if not folder else '',
        'alternates': '\n'.join(alternates),
        'og_locale': '\n'.join(og),
        'font_link': font_link,
        'font_css': font_css,
        'picker': picker,
        'picker_item': picker_item,
        'footer_langs': footer,
        'lang_strings': f'<script type="application/json" id="lang-strings">{strings_json}</script>',
    }


# ---------------------------------------------------------------- building a page

def contexts(template):
    """Where each unit of the template stands: 'json' (a JSON script), 'attr' (a tag) or 'text'."""
    out = {}
    for m in UNIT_RE.finditer(template):
        before = template[:m.start()]
        if before.rfind('<script type="application/json"') > before.rfind('</script>'):
            where = 'json'
        elif before.rfind('<') > before.rfind('>'):
            where = 'attr'
        else:
            where = 'text'
        out.setdefault(key(m.group(1)), set()).add(where)
    return out


def shape(text):
    """What a translation must keep from its English: tags, values, plurals and named blanks."""
    return (TAG_RE.findall(text), sorted(VALUE_RE.findall(text)), sorted(n for n, _ in PLURAL_RE.findall(text)),
            sorted(NAMED_RE.findall(PLURAL_RE.sub('', text))))


def check_dictionary(code, d, units, where):
    problems = []
    for k in units:
        if k not in d:
            problems.append(f'{code}: missing: {k}')
            continue
        v = d[k]
        if not isinstance(v, str) or not v.strip():
            problems.append(f'{code}: empty: {k}')
            continue
        if shape(v) != shape(k):
            problems.append(f'{code}: tags, values or blanks differ from the English: {k}')
        forms = len(PLURAL_FORMS.get(code, ('one', 'other')))
        for name, body in PLURAL_RE.findall(v):
            if len(body.split('|')) != forms:
                problems.append(f'{code}: {{#{name}}} needs {forms} forms: {v}')
        if '"' in v or '\\' in v:
            problems.append(f'{code}: a straight double quote or backslash (use typographic quotes): {k}')
        if re.search(r'&(?![a-zA-Z]+;|#[0-9]+;)', v):
            problems.append(f'{code}: a bare & (write &amp;): {k}')
        if where.get(k, set()) & {'attr', 'json'} and re.search(r'[<>]', v):
            problems.append(f'{code}: a tag in a text that goes in an attribute: {k}')
    for k in d:
        if k not in units:
            problems.append(f'{code}: stale (not in the template any more): {k}')
    return problems


def relink(html):
    """The page's relative links, seen from a folder one level down (pictures and the kit stay shared)."""
    def fix(url):
        if not url or re.match(r'(#|/|[a-z]+:|\{)', url):
            return url
        return '../' + url

    def attr(m):
        name, val = m.group(1), m.group(2)
        if name == 'srcset':
            val = ', '.join(fix(part.strip()) for part in val.split(','))
        else:
            val = fix(val)
        return f'{name}="{val}"'
    return re.sub(r'\b(src|href|srcset)="([^"]*)"', attr, html)


def render(template, code, folder, d):
    t = (lambda s: s) if d is None else (lambda s: d[key(s)])
    html = UNIT_RE.sub(lambda m: t(key(m.group(1))), template)
    if folder:
        html = relink(html)
    values, counts = facts(code)
    values.update(blocks(code, folder, t))
    forms = PLURAL_FORMS.get(code, ('one', 'other'))

    def pick(m):
        name, body = m.group(1), m.group(2).split('|')
        return body[forms.index(plural(code, counts[name]))]
    html = PLURAL_RE.sub(pick, html)
    html = VALUE_RE.sub(lambda m: values[m.group(1)], html)
    left = re.findall(r'\[\[|\]\]|\{=[a-z_]+\}|\{#[a-z_]+:', html)
    if left:
        raise SystemExit(f'{code}: left in the page: {left[:5]}')
    for block in re.findall(r'<script type="application/(?:ld\+)?json"[^>]*>(.*?)</script>', html, re.S):
        json.loads(block)
    return html


def body_tags(html):
    """The body's tags, counted (each translation already keeps its own tags in order)."""
    return sorted(TAG_RE.findall(html[html.index('<body'):]))


def main():
    sys.stdout.reconfigure(encoding='utf-8')
    template = TEMPLATE.read_text(encoding='utf-8')
    units = list(dict.fromkeys([key(u) for u in UNIT_RE.findall(template)] + EXTRA_UNITS))
    if '--units' in sys.argv:
        print(json.dumps({u: u for u in units}, ensure_ascii=False, indent=1))
        return
    where = contexts(template)
    for u in EXTRA_UNITS:
        where.setdefault(u, set()).add('attr')
    problems, dicts = [], {}
    for code, folder, *_ in LANGS:
        if code == DEFAULT:
            continue
        path = LOCALES / f'{code}.json'
        if not path.exists():
            problems.append(f'{code}: no dictionary at {path}')
            continue
        dicts[code] = json.loads(path.read_text(encoding='utf-8'))
        problems += check_dictionary(code, dicts[code], units, where)
    if problems:
        print('\n'.join(problems), file=sys.stderr)
        raise SystemExit(f'{len(problems)} problem(s); nothing written')
    pages = {}
    for code, folder, *_ in LANGS:
        pages[folder] = render(template, code, folder, dicts.get(code))
    english = body_tags(pages[''])
    for folder, html in pages.items():
        if body_tags(html) != english:
            raise SystemExit(f'{folder}: its tags differ from the English page')
    if '--check' in sys.argv:
        print(f'ok: {len(units)} texts in {len(LANGS)} languages')
        return
    for folder, html in pages.items():
        out = DOCS / folder / 'index.html' if folder else DOCS / 'index.html'
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(html, encoding='utf-8', newline='\n')
        print(f'wrote {out.relative_to(HERE.parent).as_posix()}')


if __name__ == '__main__':
    main()
