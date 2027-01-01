// Keeps the opacity of gradients for the PDF, where WebKit on macOS loses it: the
// PDF writer of the system knows gradients of colours only, so what should fade out
// would hide what is under it.
//
// Below each gradient that is not opaque this puts another one of the same shape.
// Its red is the opacity, and its green and blue say that it is one of these.
// soft_masks.rs in the PDF crate takes it out of the PDF again and gives its opacity
// to the one above it.
//
// A gradient that is repeated is printed as a picture, which has its opacity.  The
// other one is a picture then too, and is only taken out.
//
// And nothing in the PDF says what is a CSS mask, so below each there is a gradient
// with a green and blue of its own.

try {
    (() => {
        const ATTRIBUTE = 'data-wkhtmltopdf-gradients';
        const GRADIENT = /^-webkit-gradient\(|^(?:-webkit-)?(?:repeating-)?(?:linear|radial)-gradient\(/;
        const COLOUR = /\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\([^()]*\)/g;
        const COLOUR_SPACE = /\s*\bin [a-z][\w-]*(?: (?:shorter|longer|increasing|decreasing) hue)?/;

        // What has a value for each layer.  For a mask, that is also the one at the
        // bottom that says so.
        const BACKGROUND = {
            image: 'background-image',
            lists: ['position', 'size', 'repeat', 'origin', 'clip', 'attachment', 'blend-mode']
                .map(name => `background-${name}`),
            bottom: null,
        };
        const MASKS = ['', '-webkit-'].map(prefix => ({
            image: `${prefix}mask-image`,
            lists: ['position', 'size', 'repeat', 'origin', 'clip', 'mode', 'composite']
                .map(name => `${prefix}mask-${name}`),
            bottom: {
                image: 'linear-gradient(rgb(0, MASK_REST), rgb(0, MASK_REST))',
                position: '0% 0%',
                size: 'auto',
                repeat: 'no-repeat',
                origin: 'border-box',
                clip: 'border-box',
                mode: 'match-source',
                composite: prefix ? 'source-over' : 'add',
            },
        }));
        const MASK = MASKS.find(({ image }) => CSS.supports(image, 'none'));

        // The parts between the commas that are not in brackets or quotes.
        const split = list => {
            const parts = [''];
            let depth = 0;
            for (const [token] of list.matchAll(/"(?:\\[^]|[^"\\])*"|[^"]/g)) {
                if (token === '(') depth++;
                if (token === ')') depth--;
                if (token === ',' && depth === 0) {
                    parts.push('');
                } else {
                    parts[parts.length - 1] += token;
                }
            }
            return parts.map(part => part.trim());
        };

        // Computed colours are `rgb(1, 2, 3)`, `rgba(1, 2, 3, 0.5)` or such as
        // `oklab(0.5 0.1 0.1 / 0.5)`.
        const opacityOf = colour => {
            const [, modern] = colour.split('/');
            const legacy = colour.split(',')[3];
            const opacity = parseFloat(modern ?? legacy ?? 1);
            return Number.isNaN(opacity) ? 0 : opacity;
        };

        // The gradient that says how opaque another one is, if that is needed.
        const opacityGradient = image => {
            if (!GRADIENT.test(image)) return null;
            if (!(image.match(COLOUR) ?? []).some(colour => opacityOf(colour) < 1)) return null;
            return image
                .replace(COLOUR_SPACE, '')
                .replace(/\(\s*,/, '(')
                .replace(COLOUR, colour =>
                    `rgb(${Math.round(opacityOf(colour) * 255)}, OPACITY_REST)`);
        };

        // What to set for an element or what is before or after it.
        const changesOf = style => {
            const changes = [];
            for (const { image, lists, bottom } of [BACKGROUND, MASK]) {
                const value = style.getPropertyValue(image);
                if (!value || value === 'none') continue;
                const images = split(value);
                const added = images.map(opacityGradient);
                if (!bottom && !added.some(Boolean)) continue;

                const set = (name, other) => {
                    const values = name === image ? images : split(style.getPropertyValue(name));
                    if (!values[0]) return;
                    const layers = images.flatMap((_, index) => {
                        const value = values[index % values.length];
                        return added[index] ? [value, other(value, index)] : [value];
                    });
                    const last = bottom?.[name.split('mask-')[1]];
                    if (last) layers.push(last);
                    changes.push([name, layers.join(', ')]);
                };
                set(image, (_, index) => added[index]);
                for (const name of lists) {
                    set(name, value => name.endsWith('blend-mode') ? 'normal' : value);
                }
            }
            return changes;
        };

        // All is read before the first change, because every change makes the engine
        // work out the styles again.
        const elements = [];
        const pseudos = new Map();

        const visitRoot = root => {
            for (const element of root.children) visit(element, root);
        };
        const visit = (element, root) => {
            const view = element.ownerDocument.defaultView;
            if (!view) return;
            const style = view.getComputedStyle(element);
            // What has a filter is printed as a picture, where nobody can take the
            // other gradient out.
            if (style.display === 'none' || style.filter !== 'none') return;
            const changes = changesOf(style);
            if (changes.length) elements.push([element, changes]);
            for (const pseudo of ['::before', '::after']) {
                const style = view.getComputedStyle(element, pseudo);
                if (style.content === 'none' || style.filter !== 'none') continue;
                const changes = changesOf(style);
                if (!changes.length) continue;
                if (!pseudos.has(root)) pseudos.set(root, []);
                pseudos.get(root).push([element, pseudo, changes]);
            }
            if (element.shadowRoot) visitRoot(element.shadowRoot);
            if (/^i?frame$/.test(element.localName) && element.contentDocument) {
                visitRoot(element.contentDocument);
            }
            for (const child of element.children) visit(child, root);
        };
        visitRoot(document);

        for (const [element, changes] of elements) {
            // It would start as it was and change bit by bit.
            element.style.setProperty('transition', 'none', 'important');
            for (const [name, value] of changes) {
                element.style.setProperty(name, value, 'important');
            }
        }

        let count = 0;
        for (const [root, rules] of pseudos) {
            const css = rules.map(([element, pseudo, changes]) => {
                if (!element.hasAttribute(ATTRIBUTE)) element.setAttribute(ATTRIBUTE, count++);
                const index = element.getAttribute(ATTRIBUTE);
                const values = [['transition', 'none'], ...changes]
                    .map(([name, value]) => `${name}: ${value} !important`);
                // It counts for more than what the page is likely to have.
                const selector = `[${ATTRIBUTE}="${index}"]:not(${"#wkhtmltopdf".repeat(4)})${pseudo}`;
                return `${selector} { ${values.join('; ')} }`;
            }).join('\n');
            const owner = root.ownerDocument ?? root;
            if (root.adoptedStyleSheets) {
                // Not an element, which the page's content security policy could
                // forbid.
                const sheet = new owner.defaultView.CSSStyleSheet();
                sheet.replaceSync(css);
                root.adoptedStyleSheets = [...root.adoptedStyleSheets, sheet];
            } else {
                const style = owner.createElement('style');
                style.textContent = css;
                (root.documentElement ?? root).append(style);
            }
        }
    })();
} catch (error) {
    // The page prints as it is.
    console.error(error);
}
