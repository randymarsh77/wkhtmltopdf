// Makes a page print with its screen styles.
//
// Qt WebEngine and WebKitGTK always print with the media type `print`, and have
// no setting for it.  So this rewrites the media queries of the page: what asks
// for `print` never applies any more, and what asks for `screen` always does.
// On the screen that changes nothing.
//
// A page may not read a style sheet that comes from elsewhere, and for a local
// page every other file is elsewhere.  The program that runs this gets the text
// of those, and they are replaced by a <style>.
//
// Evaluate this file in a world of its own, where the page cannot see it.  Then
// call `screenStyles()`, and again for as long as it answers one of these:
//
//   load URL   call `screenStyles(text, url)` with that style sheet and the URL
//              it came from in the end, both in base64, or `screenStyles(null)`
//   wait       call again a little later
//
// The last answer is `done`, followed by a line for each URL whose print styles
// may still apply because it could not be read.
(() => {
    const FONTS_TIMEOUT = 10000;

    // What was asked for, by URL: { css, base }, or null if it was not found.
    const loaded = new Map();
    const unread = new Set();
    let asked = null;
    let waitUntil = null;

    class Missing {
        constructor(url) {
            this.url = url;
        }
    }

    const decode = base64 => {
        const bytes = Uint8Array.from(atob(base64), char => char.charCodeAt(0));
        const start = String.fromCharCode(...bytes.slice(0, 100));
        const charset = /^@charset "([^"]*)";/.exec(start);
        for (const label of [charset && charset[1], 'utf-8']) {
            try {
                if (label) return new TextDecoder(label, { fatal: true }).decode(bytes);
            } catch {
                // Not in that encoding, or there is none of that name.
            }
        }
        return new TextDecoder(document.characterSet).decode(bytes);
    };

    // ── Style sheets as text ────────────────────────────────────────────────

    const STRING = String.raw`"((?:\\[^]|[^"\\])*)"|'((?:\\[^]|[^'\\])*)'`;
    const URL_TOKEN = String.raw`url\(\s*(?:${STRING}|((?:\\[^]|[^\\"'()\s])*))\s*\)`;
    const COMMENT = String.raw`/\*[^]*?\*/`;
    const BEFORE_IMPORT = new RegExp(
        String.raw`(?:\s|<!--|-->|${COMMENT}|@charset\s[^;]*;|@layer\s[^;{]*;)*`, 'iy');
    const IMPORT = new RegExp(String.raw`@import\s*(?:${URL_TOKEN}|${STRING})([^;]*)(?:;|$)`, 'iy');
    const IMPORT_CONDITIONS = new RegExp(
        String.raw`^\s*(?:(layer)\b(?:\(([^)]*)\))?)?` +
        String.raw`\s*(?:supports\(((?:[^()]|\((?:[^()]|\([^()]*\))*\))*)\))?\s*([^]*?)\s*$`, 'i');
    const URLS = new RegExp(`${COMMENT}|${URL_TOKEN}|${STRING}`, 'gi');

    const unescape = text => text.replace(/\\([^0-9a-f])/gi, '$1');

    // The text means the same in another place.
    const withAbsoluteUrls = (css, base) =>
        css.replace(URLS, (token, double, single, bare) => {
            const url = unescape(double ?? single ?? bare ?? '');
            if (!/^url\(/i.test(token) || url === '' || url.startsWith('#')) return token;
            try {
                return `url(${JSON.stringify(new URL(url, base).href)})`;
            } catch {
                return token;
            }
        });

    // The text with what it imports in it, or null if some of that is missing.
    const withImports = (css, base, parents) => {
        let position = 0;
        let result = '';
        for (;;) {
            BEFORE_IMPORT.lastIndex = position;
            const before = BEFORE_IMPORT.exec(css)[0];
            result += before.replace(/@charset\s[^;]*;/i, '');
            position += before.length;

            IMPORT.lastIndex = position;
            const rule = IMPORT.exec(css);
            if (!rule) return result + withAbsoluteUrls(css.slice(position), base);
            position += rule[0].length;

            const url = unescape(rule.slice(1, 6).find(part => part !== undefined));
            const imported = textOf(new URL(url, base).href, base, parents);
            if (imported === null) return null;
            const [, isLayer, layer, supports, media] = IMPORT_CONDITIONS.exec(rule[6]);
            let block = `${imported}\n`;
            if (isLayer) block = `@layer ${layer ?? ''} {${block}}`;
            if (supports) block = `@supports (${supports}) {${block}}`;
            if (media) block = `@media ${media} {${block}}`;
            result += block;
        }
    };

    // The same for the style sheet at a URL that `user` refers to.
    const textOf = (url, user, parents) => {
        // It is in there already.
        if (parents.includes(url)) return '';
        // What comes from the network may not read local files.
        const isAllowed = /^(?:https?|data):/.test(url) ||
            url.startsWith('file:') && user.startsWith('file:');
        if (isAllowed && !loaded.has(url)) throw new Missing(url);
        const sheet = isAllowed ? loaded.get(url) : null;
        if (sheet === null) {
            unread.add(url);
            return null;
        }
        return withImports(sheet.css, sheet.base, [...parents, url]);
    };

    // ── Style sheets as objects ─────────────────────────────────────────────

    const NEVER = 'speech';

    // Rewrites a list of media queries.  Says whether it can still apply.
    const rewriteMedia = list => {
        const before = list.mediaText;
        const after = before.replace(
            /(^|,)(\s*(?:(?:not|only)\s+)?)(screen|print)(?=\s*(?:,|$|and\b))/gi,
            (_, start, modifier, type) =>
                start + modifier + (type.toLowerCase() === 'print' ? NEVER : 'all'));
        if (after !== before) list.mediaText = after;
        return after !== NEVER;
    };

    const rulesOf = sheet => {
        try {
            return sheet.cssRules;
        } catch {
            return null;
        }
    };

    // Rewrites the rules that can be read.  Says whether that was all of them.
    const rewriteRules = rules => {
        let isComplete = true;
        for (const rule of rules) {
            if (rule.media && !rewriteMedia(rule.media)) continue;
            const inner = rule.styleSheet ? rulesOf(rule.styleSheet) : rule.cssRules ?? [];
            if (inner === null || !rewriteRules(inner)) isComplete = false;
        }
        return isComplete;
    };

    const rewriteSheet = sheet => {
        if (sheet.disabled || !rewriteMedia(sheet.media)) return;
        const rules = rulesOf(sheet);
        if (rules !== null && rewriteRules(rules)) return;

        const owner = sheet.ownerNode;
        const css = sheet.href
            ? textOf(sheet.href, document.URL, [])
            : withImports(owner.textContent, owner.baseURI, []);
        // Most have nothing to rewrite, and can stay as they are.
        if (css === null || !/\b(?:screen|print)\b/i.test(css)) return;

        const style = owner.ownerDocument.createElement('style');
        style.media = sheet.media.mediaText;
        style.nonce = owner.nonce ?? '';
        style.textContent = css;
        owner.replaceWith(style);
        if (style.sheet) {
            rewriteRules(style.sheet.cssRules);
            waitUntil ??= Date.now() + FONTS_TIMEOUT;
        } else {
            // The page's content security policy forbids it.
            style.replaceWith(owner);
            unread.add(sheet.href ?? owner.baseURI);
        }
    };

    // Rewrites a document or a shadow tree, and all in it.
    const rewriteTree = root => {
        for (const sheet of [...root.styleSheets]) rewriteSheet(sheet);
        for (const sheet of root.adoptedStyleSheets ?? []) {
            if (rewriteMedia(sheet.media)) rewriteRules(sheet.cssRules);
        }
        for (const element of root.querySelectorAll('*')) {
            if (element.shadowRoot) rewriteTree(element.shadowRoot);
            if (!/^i?frame$/.test(element.localName)) continue;
            if (element.contentDocument) {
                rewriteTree(element.contentDocument);
            } else if (element.src && element.getClientRects().length > 0) {
                unread.add(element.src);
            }
        }
    };

    window.screenStyles = (text, url) => {
        if (asked !== null) {
            loaded.set(asked, text === null ? null : { css: decode(text), base: atob(url) });
            asked = null;
        }
        try {
            rewriteTree(document);
        } catch (missing) {
            if (!(missing instanceof Missing)) throw missing;
            asked = missing.url;
            return `load ${asked}`;
        }
        if (waitUntil !== null) {
            // A new style sheet gets its fonts anew, once the page is laid out.
            document.documentElement.getBoundingClientRect();
            if (document.fonts.status === 'loading' && Date.now() < waitUntil) return 'wait';
        }
        return ['done', ...unread].join('\n');
    };
})();
