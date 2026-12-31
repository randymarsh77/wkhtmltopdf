// Tells what `PageFacts` says about a page, as JSON.
//
// MARK_STYLE is null, or the style of a mark to put into each heading, as a
// function of the number of the heading.  The mark is in the PDF then, where it
// says which page the heading is on: see `Marks` in renderer.rs.

(() => {
    const markStyle = MARK_STYLE;

    const body = document.body || document.documentElement;
    const bodyEnd = scrollY + body.getBoundingClientRect().bottom;

    const headings = [];
    if (markStyle) {
        // Those of the original.  All are read before the first one is changed,
        // because every change makes the engine lay out the page again.
        for (const element of document.querySelectorAll('h1,h2,h3,h4,h5,h6,h7,h8,h9')) {
            const text = (element.innerText || '').replace(/\n/g, ' ').trim();
            if (text) headings.push([element, Number(element.localName[1]), text]);
        }
    }
    headings.forEach(([element], index) => {
        const mark = document.createElement('a');
        mark.href = 'MARK_SCHEME:' + index;
        mark.style.cssText = `all: initial !important; position: absolute !important;
            width: 1px !important; height: 1px !important; ${markStyle(index)}`;
        try {
            // Where no selector of the page finds it, or counts it as a child.
            element.attachShadow({ mode: 'closed' })
                .append(mark, document.createElement('slot'));
        } catch {
            // It has a shadow tree already, or cannot have one.
            element.prepend(mark);
        }
    });

    return JSON.stringify({
        width: PAGE_SIZE[0],
        bodyEnd,
        title: document.title,
        headings: headings.map(([, level, text]) => [level, text]),
    });
})()
