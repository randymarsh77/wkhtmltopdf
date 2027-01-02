// Calls `report` with the status and the URL of each part of the page that does not
// load, as in `404 http://host/picture.png`, for engines that do not say it themselves.
//
// The status is 0 where the browser does not tell it: for what comes from another
// server, in old versions of Chromium, and when nobody answered.  A status below 400
// takes back what was said before: the part is there, and only broken.  So can be a
// local file, for which there is no status.
//
// Each frame has to run this, before anything of it loads.  It cannot see what a style
// sheet from another server uses, such as a background.
report => {
    // What a page is complete without: its icon, what it may need later, and films.
    const isNeeded = (url, kind) => {
        if (['audio', 'beacon', 'other', 'track', 'video'].includes(kind)) return false;
        const links = [...document.querySelectorAll('link')].filter(link => link.href === url);
        return links.length === 0 || links.some(({ rel }) => /stylesheet|preload/i.test(rel));
    };
    const statuses = new Map();
    const broken = new Set();
    new PerformanceObserver(list => {
        for (const { name, initiatorType, responseStatus } of list.getEntries()) {
            if (!responseStatus) continue;
            statuses.set(name, responseStatus);
            const isMissing = responseStatus >= 400 && isNeeded(name, initiatorType);
            if (isMissing || broken.has(name)) {
                report(`${responseStatus} ${name}`);
            }
        }
    }).observe({ type: 'resource', buffered: true });
    // These events do not bubble.
    addEventListener('error', ({ target }) => {
        if (target instanceof HTMLMediaElement || target instanceof HTMLSourceElement) return;
        // In SVG it is an object.
        const href = target.href?.baseVal ?? target.href;
        const url = target.currentSrc || target.src || href || target.data;
        if (typeof url !== 'string' || !url) return;
        const name = new URL(url, document.baseURI).href.split('#')[0];
        if (!isNeeded(name)) return;
        broken.add(name);
        const status = statuses.get(name) ?? 0;
        if (status === 0 || status >= 400) report(`${status} ${name}`);
    }, true);
    // Frames have no such event.  Whoever gets these can look whether the file is there.
    addEventListener('load', () => {
        for (const { src, data } of document.querySelectorAll('iframe, object')) {
            const url = src || data;
            if (url.startsWith('file:')) report(`0 ${url.split('#')[0]}`);
        }
    });
}
