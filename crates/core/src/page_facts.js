// Tells what `PageFacts` says about a page, as JSON, and marks where things are
// for the PDF: see `Marks` and `RULERS` in renderer.rs.
//
// FIND_HEADINGS says whether to mark the headings, and the entries of a table of
// contents.  FIND_NAMES has the names that other pages may link to.  MARK_COLOUR is
// null where links are the marks.  Otherwise it is a function that gives the colour
// of a mark for its number, and the links of the page are marked as well.
// PRINT_BACKGROUNDS says whether the engine prints backgrounds.

(() => {
    const markColour = MARK_COLOUR;
    const printBackgrounds = PRINT_BACKGROUNDS;
    const findHeadings = FIND_HEADINGS;
    const findNames = FIND_NAMES;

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
            const isShown = other => other.getClientRects().length > 0;
            // Such as a picture, which shows nothing that is in it.
            if (isShown(element) && !isShown(mark)) element.before(mark);
        }
        return mark;
    };

    // Fill the boxes of elements.  An inline one has a box in each of its lines.
    const marked = new Set();
    const markBoxes = (elements, colour) => {
        for (const element of elements) {
            marked.add(element);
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
            if (printBackgrounds && !hasBackground) {
                set('background-color', colour);
            } else if (style.outlineStyle === 'none') {
                // Just inside of the box, or around all of its boxes.  A shadow that
                // fills the box would do as well, but WebKitGTK 2.50 draws none.
                set('outline', `1px solid ${colour}`);
                set('outline-offset', '-1px');
            }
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
    const indexOf = element => {
        if (!elements.has(element)) elements.set(element, elements.size);
        return elements.get(element);
    };

    const named = name =>
        document.getElementById(name) || document.getElementsByName(name)[0];
    const pageUrl = location.href.split('#')[0];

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
        if (page !== pageUrl) return { url: url.href };
        let id = name;
        try {
            id = decodeURIComponent(id);
        } catch {
            // It is no code but the name itself.
        }
        const element = document.getElementById(name) || named(id);
        if (!element) return !id || id.toLowerCase() === 'top' ? 'top' : null;
        return { element: indexOf(element) };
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
        // A link has a mark already, and one with an outline gets another area from
        // WebKit on macOS, next to it.
        if (markColour && !marked.has(element) && box.width > 0 && box.height > 0) {
            markBoxes([element], markColour(markCount++));
            return;
        }
        const mark = markStart(element);
        // What is in the box may be in its middle.  Its border can be clipped away.
        const start = mark.getBoundingClientRect();
        const down = box.top + element.clientTop - start.top;
        if (start.width > 0 && Math.abs(down) > 1) {
            mark.style.setProperty('transform', `translateY(${down}px)`, 'important');
        }
    };

    // All is read before the first change, because every change makes the engine
    // lay out the page again.
    const headings = [];
    if (findHeadings) {
        // Those of the original.
        for (const element of document.querySelectorAll('h1,h2,h3,h4,h5,h6,h7,h8,h9')) {
            const text = (element.innerText || '').replace(/\n/g, ' ').trim();
            if (text) headings.push([element, Number(element.localName[1]), text]);
        }
    }
    // The entries of a table of contents, which headings link back to.
    const anchors = findHeadings ?
        [...document.querySelectorAll('a[name^="ANCHOR_PREFIX"]')] : [];
    const links = [];
    if (markColour) {
        for (const link of document.querySelectorAll('a')) {
            const target = targetOf(link);
            const boxes = target ? boxesOf(link) : [];
            if (boxes.length) links.push([boxes, target]);
        }
    }
    const names = findNames.filter(named);
    const nameIndexes = names.map(name => indexOf(named(name)));

    const headingMarks = headings.map(([element]) => markStart(element));
    for (const element of anchors) markStart(element);
    for (const [boxes] of links) markBoxes(boxes, markColour(markCount++));
    for (const element of elements.keys()) markPlace(element);

    if (!markColour) {
        // Two links to themselves.  The PDF has the areas of both, which are right,
        // and the places that they lead to, which may not be: see `correct_places`
        // in links.rs.  They are next to the body, where no style of the page that
        // counts elements is likely to notice them.
        RULERS.forEach((name, index) => {
            const ruler = document.createElement('a');
            ruler.id = name;
            ruler.href = '#' + name;
            ruler.style.cssText = `all: initial !important; position: absolute !important;
                left: 0 !important; top: ${index * 4}px !important;
                width: 1px !important; height: 1px !important;`;
            document.documentElement.append(ruler);
        });
    }

    // Where a heading is, from its mark on.
    const areaOf = (element, mark) => {
        const box = element.getBoundingClientRect();
        const start = mark.getBoundingClientRect();
        return [box.left - start.left, box.top - start.top, box.width, box.height];
    };

    return JSON.stringify({
        width: PAGE_SIZE[0],
        bodyEnd,
        title: document.title,
        headings: headings.map(([element, level, text], index) =>
            [level, text, areaOf(element, headingMarks[index])]),
        anchors: anchors.map(element => element.name),
        links: links.map(([, target]) => target),
        elementCount: elements.size,
        hasMarks: markCount > 0 || !markColour,
        url: pageUrl,
        names: nameIndexes.map((element, index) => [names[index], element]),
    });
})()
