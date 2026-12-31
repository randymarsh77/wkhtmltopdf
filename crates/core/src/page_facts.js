// Tells what `PageFacts` says about a page, as JSON, and marks where things are
// for the PDF: see `Marks` in renderer.rs.
//
// FIND_HEADINGS says whether to mark the headings.  MARK_COLOUR is null where
// links are the marks.  Otherwise it is a function that gives the colour of a
// mark for its number, and the links of the page are marked as well.

(() => {
    const markColour = MARK_COLOUR;

    const body = document.body || document.documentElement;
    const bodyEnd = scrollY + body.getBoundingClientRect().bottom;

    let markCount = 0;

    // Mark the top left of what is in an element.
    const markStart = element => {
        const index = markCount++;
        const mark = document.createElement(markColour ? 'wkhtmltopdf-mark' : 'a');
        if (!markColour) mark.href = 'MARK_SCHEME:' + index;
        mark.style.cssText = `all: initial !important; position: absolute !important;
            width: 1px !important; height: 1px !important;`;
        if (markColour) {
            mark.style.cssText += `background: ${markColour(index)} !important;
                -webkit-print-color-adjust: exact !important`;
        }
        try {
            // Where no selector of the page finds it, or counts it as a child.
            element.attachShadow({ mode: 'closed' })
                .append(mark, document.createElement('slot'));
        } catch {
            // It has a shadow tree already, or cannot have one.
            element.prepend(mark);
        }
    };

    // Fill the boxes of elements.  An inline one has a box in each of its lines.
    const markBoxes = (elements, colour) => {
        for (const element of elements) {
            if (isInSvg(element)) {
                markSvg(element, colour);
                continue;
            }
            const set = (name, value) => element.style.setProperty(name, value, 'important');
            const style = getComputedStyle(element);
            const hasBackground = style.backgroundImage !== 'none' ||
                !/^(transparent|rgba\(.*, 0\))$/.test(style.backgroundColor);
            // It would start as it was and change bit by bit.
            set('transition', 'none');
            if (!hasBackground) {
                set('background-color', colour);
                continue;
            }
            // A shadow inside of the box is over the background and below the
            // content.  Where the box goes on in another line, WebKit draws more
            // of it than the box, by its size.
            const heights = [...element.getClientRects()].map(box => box.height);
            const size = heights.length > 1 ? Math.max(...heights) / 2 + 1 : 99999;
            const shadow = `inset 0 0 0 ${size}px ${colour}`;
            const others = style.boxShadow;
            set('box-shadow', others && others !== 'none' ? `${shadow}, ${others}` : shadow);
        }
    };

    // Whether an element is a part of a drawing, which has no boxes.
    const isInSvg = element => Boolean(element.ownerSVGElement);

    const markSvg = (element, colour) => {
        let box;
        try {
            box = element.getBBox();
        } catch {
            // It is not shown.
            return;
        }
        const rect = document.createElementNS('http://www.w3.org/2000/svg', 'rect');
        for (const side of ['x', 'y', 'width', 'height']) rect.setAttribute(side, box[side]);
        rect.style.cssText = `fill: ${colour} !important; fill-opacity: 1 !important;
            stroke: none !important`;
        element.prepend(rect);
    };

    const contains = (outer, inner) =>
        outer.left <= inner.left + 1 && outer.right >= inner.right - 1 &&
        outer.top <= inner.top + 1 && outer.bottom >= inner.bottom - 1;

    // A link, and what sticks out of it, such as a picture or a block.
    const boxesOf = link => {
        const found = [];
        const known = [];
        const visit = element => {
            const boxes = [...element.getClientRects()]
                .filter(box => box.width > 0 && box.height > 0);
            if (boxes.some(box => !known.some(other => contains(other, box)))) {
                found.push(element);
                known.push(...boxes);
            }
            // The parts of a drawing are in it.
            if (!('viewBox' in element) && !isInSvg(element)) {
                for (const child of element.children) visit(child);
            }
        };
        visit(link);
        return found;
    };

    // What the links to places in this page lead to, and its index.
    const elements = new Map();
    const targetOf = link => {
        const href = link.getAttribute('href') ??
            link.getAttributeNS('http://www.w3.org/1999/xlink', 'href');
        if (!href) return null;
        let url;
        try {
            url = new URL(href, document.baseURI);
        } catch {
            return null;
        }
        if (url.protocol === 'javascript:') return null;
        const [page, name = ''] = url.href.split(/#(.*)/s);
        if (page !== location.href.split('#')[0]) return { url: url.href };
        let id = name;
        try {
            id = decodeURIComponent(id);
        } catch {
            // It is no code but the name itself.
        }
        const element = document.getElementById(name) || document.getElementById(id) ||
            document.getElementsByName(id)[0];
        if (!element) return !id || id.toLowerCase() === 'top' ? 'top' : null;
        if (!elements.has(element)) elements.set(element, elements.size);
        return { element: elements.get(element) };
    };

    // Mark where an element starts.
    const markPlace = element => {
        if (isInSvg(element)) element = element.ownerSVGElement;
        const { display } = getComputedStyle(element);
        if (/^table-(row|column|header|footer)/.test(display)) {
            // These have no room for more than cells.
            element = element.querySelector('td, th') || element;
        }
        const box = element.getBoundingClientRect();
        if (box.width > 0 && box.height > 0) {
            markBoxes([element], markColour(markCount++));
        } else {
            markStart(element);
        }
    };

    // All is read before the first change, because every change makes the engine
    // lay out the page again.
    const headings = [];
    if (FIND_HEADINGS) {
        // Those of the original.
        for (const element of document.querySelectorAll('h1,h2,h3,h4,h5,h6,h7,h8,h9')) {
            const text = (element.innerText || '').replace(/\n/g, ' ').trim();
            if (text) headings.push([element, Number(element.localName[1]), text]);
        }
    }
    const links = [];
    if (markColour) {
        for (const link of document.querySelectorAll('a')) {
            const target = targetOf(link);
            const boxes = target ? boxesOf(link) : [];
            if (boxes.length) links.push([boxes, target]);
        }
    }

    for (const [element] of headings) markStart(element);
    for (const [boxes] of links) markBoxes(boxes, markColour(markCount++));
    for (const element of elements.keys()) markPlace(element);

    return JSON.stringify({
        width: PAGE_SIZE[0],
        bodyEnd,
        title: document.title,
        headings: headings.map(([, level, text]) => [level, text]),
        links: links.map(([, target]) => target),
        elementCount: elements.size,
    });
})()
