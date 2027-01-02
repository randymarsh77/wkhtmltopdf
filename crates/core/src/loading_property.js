// Gives pictures and frames the property `loading` again.
//
// WebKit is told to load what is lazy at once, because nobody scrolls to it.  But then it
// has no such property either, and a page that looks for that takes WebKit for an old
// browser: it waits for somebody to scroll, or gives its pictures no address.
//
// Each frame has to run this in the world of the page, before its scripts.
for (const { prototype } of [HTMLImageElement, HTMLIFrameElement]) {
    if ('loading' in prototype) continue;
    Object.defineProperty(prototype, 'loading', {
        configurable: true,
        enumerable: true,
        get() {
            return /^lazy$/i.test(this.getAttribute('loading')) ? 'lazy' : 'eager';
        },
        set(value) {
            this.setAttribute('loading', value);
        },
    });
}
