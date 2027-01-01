// Adds the style sheet of --user-style-sheet to a page, unless it is there already:
// a page can replace the list that it is in.
//
// What a page says itself wins over it, except over what is `!important`.  That is
// what a layer does too: styles that are in none win over those that are in one, and
// with `!important` it is the other way round.
css => {
    const LAYER = 'wkhtmltopdf-user-style';
    const isOurs = sheet => sheet.cssRules[0]?.name === LAYER;
    if (document.adoptedStyleSheets.some(isOurs)) return;
    // Not an element, which the page's content security policy could forbid.
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(`@layer ${LAYER} {${css}\n}`);
    document.adoptedStyleSheets = [sheet, ...document.adoptedStyleSheets];
}
