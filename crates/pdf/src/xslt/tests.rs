use super::*;

const OUTLINE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<outline xmlns="http://wkhtmltopdf.org/outline">
  <item title="Doc A" page="1" link="0" backLink="1">
    <item title="One &amp; &lt;b&gt;" page="2" link="2" backLink="3">
      <item title="Sub é" page="2" link="4" backLink="5"/>
      <item title="Sub 10" page="10" link="6" backLink="7"/>
    </item>
    <item title="Two" page="9" link="8" backLink="9"/>
  </item>
  <item title="" page="11" link="" backLink=""/>
</outline>"#;

fn sheet(version: &str, body: &str, more: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
<!DOCTYPE xsl:stylesheet [<!ENTITY nbsp "&#160;">]>
<xsl:stylesheet version="{version}" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
  xmlns:o="http://wkhtmltopdf.org/outline" xmlns="http://www.w3.org/1999/xhtml">
  <xsl:output indent="yes"/>
  <xsl:template match="o:outline">{body}</xsl:template>{more}
</xsl:stylesheet>"#
    )
}

/// What a template for the outline gives, with more templates next to it.
fn result(body: &str, more: &str) -> Result<String, String> {
    let html = transform(&sheet("2.0", body, more), OUTLINE)?;
    Ok(html.strip_prefix('\u{feff}').expect("a mark").to_owned())
}

#[track_caller]
fn assert_result(body: &str, more: &str, expected: &str) {
    assert_eq!(result(body, more).as_deref(), Ok(expected), "{body}");
}

/// The result of an expression.
#[track_caller]
fn assert_value(expression: &str, expected: &str) {
    let expression = expression.replace('<', "&lt;").replace('"', "&quot;");
    let body = format!("<xsl:value-of select=\"{expression}\"/>");
    assert_result(&body, "", expected);
}

#[track_caller]
fn assert_error(body: &str, more: &str, expected: &str) {
    let error = result(body, more).expect_err(body);
    assert!(error.contains(expected), "{error}");
}

#[test]
fn instructions_do_what_they_do_in_the_original() {
    // Most of these were run with wkhtmltopdf 0.12.6.1.
    for (body, expected) in [
        (
            "<xsl:for-each select='//o:item'>\
             <xsl:sort select='@title' order='descending'/><xsl:value-of select='@link'/>\
             </xsl:for-each>",
            "84620",
        ),
        (
            "<xsl:for-each select='//o:item'>\
             <xsl:sort select='@page' data-type='number' order='{&quot;ascending&quot;}'/>\
             <xsl:sort select='@title' order='descending'/><xsl:value-of select='@link'/>\
             </xsl:for-each>",
            "04286",
        ),
        (
            "<xsl:for-each select='//o:item'>&nbsp;<xsl:value-of select='position()'/>of\
             <xsl:value-of select='last()'/></xsl:for-each>",
            "\u{a0}1of6\u{a0}2of6\u{a0}3of6\u{a0}4of6\u{a0}5of6\u{a0}6of6",
        ),
        (
            "<xsl:variable name='v'><b>rich</b></xsl:variable>\
             <xsl:copy-of select='$v'/><xsl:value-of select='$v'/>",
            "<b>rich</b>rich",
        ),
        (
            "<xsl:element name='{concat(&quot;h&quot;, 2)}'>\
             <xsl:attribute name='id'>a&lt;b</xsl:attribute>\
             <xsl:attribute name='class' select='1, 2'/>x</xsl:element>",
            "<h2 id=\"a&lt;b\" class=\"1 2\">x</h2>",
        ),
        (
            "<xsl:value-of select='//o:item/@link' separator=', '/>",
            "0, 2, 4, 6, 8, ",
        ),
        (
            "<p title='{@none}{{{1 + 1}}}' xml:lang='en'><xsl:text> </xsl:text>\
             <xsl:comment>a--b</xsl:comment></p>",
            "<p title=\"{2}\" xml:lang=\"en\"> <!--a- -b--></p>",
        ),
        (
            "<xsl:choose><xsl:when test='false()'>1</xsl:when><xsl:when test='o:item'>2\
             </xsl:when><xsl:otherwise>3</xsl:otherwise></xsl:choose>\
             <xsl:if test='o:none'>4</xsl:if>",
            "2",
        ),
        (
            "<xsl:copy-of select='o:item[1]/o:item[2]'/><xsl:sequence select='1, 2'/>",
            "<item title=\"Two\" page=\"9\" link=\"8\" backLink=\"9\"></item>1 2",
        ),
        (
            "<xsl:message>hello</xsl:message>\
             <xsl:value-of select='current()/o:item[1]/@title'/>",
            "Doc A",
        ),
    ] {
        assert_result(body, "", expected);
    }
}

#[test]
fn templates_are_chosen_as_in_the_original() {
    let apply = "<xsl:apply-templates select='//o:item'/>";
    let template =
        |attributes: &str, text: &str| format!("<xsl:template {attributes}>{text}</xsl:template>");
    let any = template("match='o:item'", "-");
    for (attributes, expected) in [
        ("match='o:item[@page=2]'", "-XX---"),
        ("match='o:item[2]'", "---XXX"),
        ("match='o:item/o:item'", "-XXXX-"),
        ("match='o:outline/o:item'", "X----X"),
        ("match='/o:outline//o:item[1]'", "XXX---"),
        ("match='/o:item'", "------"),
        ("match='*'", "------"),
        // Also for the outline itself.
        ("match='*' priority='1'", "X"),
        ("match='o:item' priority='-1'", "------"),
        ("match='o:item | o:other'", "XXXXXX"),
        ("match='o:item' mode='other'", "------"),
        ("match='o:item[@page=9]' mode='#all'", "----X-"),
    ] {
        let more = any.clone() + &template(attributes, "X");
        // Of two that are the same, the last one.
        assert_result(apply, &more, expected);
    }

    // Without a template, there is only the text, here of the attributes.
    let link = template("match='@link'", "(<xsl:value-of select='.'/>)");
    let body = "<xsl:apply-templates select='//@link | //@page[. &gt; 9]' mode='m'/>";
    assert_result(body, &link, "024106811");
    let link = link.replace("match", "mode='m' match");
    assert_result(body, &link, "(0)(2)(4)10(6)(8)11()");
    let modes = "<xsl:template match='o:item' mode='a'>\
                 <xsl:apply-templates select='@link' mode='#current'/></xsl:template>\
                 <xsl:template match='@link' mode='a'>a</xsl:template>";
    let body = "<xsl:apply-templates select='o:item' mode='a'/>";
    assert_result(body, modes, "aa");
}

#[test]
fn templates_have_parameters() {
    let show = "<xsl:template name='show'><xsl:param name='p' select='&quot;default&quot;'/>\
                <xsl:param name='q'><i/></xsl:param>[<xsl:value-of select='$p'/>\
                <xsl:copy-of select='$q'/><xsl:value-of select='$g'/>]</xsl:template>\
                <xsl:variable name='g' select='$h + 1'/><xsl:param name='h' select='count(//o:item)'/>";
    let body = "<xsl:variable name='g' select='0'/>\
                <xsl:call-template name='show'><xsl:with-param name='p' select='1'/>\
                <xsl:with-param name='q'>two</xsl:with-param></xsl:call-template>\
                <xsl:call-template name='show'/>";
    assert_result(body, show, "[1two7][default<i></i>7]");
    let own = "<xsl:template name='own'><xsl:value-of select='$g'/></xsl:template>";
    let body = "<xsl:variable name='g' select='0'/><xsl:call-template name='own'/>";
    assert_error(body, own, "there is no variable $g");
    let count = "<xsl:template name='count'><xsl:param name='n'/><xsl:if test='$n &gt; 0'>.\
                 <xsl:call-template name='count'><xsl:with-param name='n' select='$n - 1'/>\
                 </xsl:call-template></xsl:if></xsl:template>";
    let body = "<xsl:call-template name='count'><xsl:with-param name='n' select='900'/>\
                </xsl:call-template>";
    assert_result(body, count, &".".repeat(900));
    assert_error(&body.replace("900", "1 div 0"), count, "without an end");
}

#[test]
fn expressions_have_their_values() {
    for (expression, expected) in [
        ("count(//o:item[count(ancestor::o:item) = 1])", "2"),
        ("//o:item[@link = 6]/ancestor::*[1]/@link", "2"),
        ("name(//o:item[@link = 6]/ancestor::*[last()])", "outline"),
        ("//o:item[@link = 6]/preceding::*/@link", "4"),
        ("//o:item[@link = 4]/following::*/@link", "6 8 "),
        ("//o:item[@link = 8]/preceding-sibling::*[1]/@link", "2"),
        ("//o:item[@link = 2]/following-sibling::o:item/@link", "8"),
        ("//o:item[@link = 2]/descendant::*/@link", "4 6"),
        ("//o:item[@link = 2]/descendant-or-self::*/../@link", "0 2"),
        (
            "//o:item[@link = 2]/@title/..//self::*[@page = 10]/@link",
            "6",
        ),
        ("(//o:item)[3]/@link", "4"),
        ("//o:item[3]/@link", ""),
        ("(//*[@page = 9] | /o:outline/*)/@link", "0 8 "),
        ("*:item[1]/attribute::page", "1"),
        ("o:*[1]/@*[2]", "1"),
        ("local-name(/*)", "outline"),
        ("namespace-uri(*[1])", "http://wkhtmltopdf.org/outline"),
        ("count(//text()[normalize-space()])", "0"),
        ("count(/node())", "1"),
        ("1 + 2 * 3 - 4 div 8", "6.5"),
        ("-7 mod 3, 7 idiv 2, - (2), 0 * -1", "-1 3 -2 0"),
        ("o:item[1]/@page - 1", "0"),
        ("none + 1", ""),
        ("number('x'), number(' 1.50 '), 1 div 0", "NaN 1.5 INF"),
        ("1 = 1.0 and not('a' = 'b') or none", "true"),
        (
            "//@page = 10, //@page != 10, //@page > 11",
            "true true false",
        ),
        ("'10' < '9', 10 < 9, @page < 9", "true false false"),
        (
            "2 le 2, 2 lt 2, 2 ge 3, 'a' ne 'b'",
            "true false false true",
        ),
        ("true() = 'x', '' = false()", "true true"),
        ("if (count(//*) > 6) then 'many' else 'few'", "many"),
        (
            "for $i in 1 to 3, $j in (1, 2) return $i * $j",
            "1 2 2 4 3 6",
        ),
        ("3 to 1, ()", ""),
        ("concat('it''s', \"a'b\", 1)", "it'sa'b1"),
        (
            "string-join(('a', 'b'), '-'), string-join((1, 2))",
            "a-b 12",
        ),
        ("substring('12345', 2, 3), substring('12345', 4)", "234 45"),
        (
            "substring('12345', 1.5, 2.6), substring('12345', 0, 3)",
            "234 12",
        ),
        (
            "substring-before('a-b', '-'), substring-after('a-b', '-')",
            "a b",
        ),
        ("substring-before('ab', '-')", ""),
        (
            "contains('abc', 'b'), starts-with('abc', 'b')",
            "true false",
        ),
        ("ends-with('abc', 'c'), string-length('é1')", "true 2"),
        ("normalize-space('  a   b ')", "a b"),
        ("translate('Doc A', 'DA ', 'dx')", "docx"),
        ("upper-case('é'), lower-case('AB')", "É ab"),
        ("sum(//@page), min(//@page), max(//@page)", "35 1 11"),
        ("avg((1, 2)), abs(-1), max(())", "1.5 1"),
        (
            "floor(-1.5), ceiling(1.2), round(2.5), round(-2.5)",
            "-2 2 3 -2",
        ),
        ("xs:integer('3.7'), string(4.0), boolean('')", "3 4 false"),
        ("exists(none), empty(none)", "false true"),
        ("generate-id() = generate-id(//*[1]/..)", "false"),
        ("generate-id(*[1]) = generate-id((//o:item)[1])", "true"),
    ] {
        assert_value(expression, expected);
    }
}

#[test]
fn old_style_sheets_take_the_first_of_many() {
    let body = "<xsl:value-of select='//o:item/@link'/>|<a b='{//o:item/@page}'/>\
                <xsl:value-of select='//@page[1] &lt; //@page[. = 10]'/>";
    let html = transform(&sheet("1.0", body, ""), OUTLINE).expect("HTML");
    assert_eq!(html, "\u{feff}0|<a b=\"1\"></a>true");
}

#[test]
fn the_result_is_html() {
    let body = "<html><head><script src='a.js'/><style>a &gt; b { c: \"&amp;\" }</style></head>\
                <body><br/><p/>1 &lt; 2 &amp;amp; <img alt='&quot;' src='a?b&amp;c'/></body></html>";
    let expected = "<html><head><script src=\"a.js\"></script><style>a > b { c: \"&\" }</style>\
                    </head><body><br><p></p>1 &lt; 2 &amp;amp; \
                    <img alt=\"&quot;\" src=\"a?b&amp;c\"></body></html>";
    assert_result(body, "", expected);
}

#[test]
fn what_is_not_known_is_an_error() {
    for (body, message) in [
        (
            "<p>\n<xsl:number/></p>",
            "line 7: <xsl:number> is not supported",
        ),
        (
            "<xsl:value-of select='format-number(1, 2)'/>",
            "format-number()",
        ),
        (
            "<xsl:value-of select='1 +'/>",
            "cannot read the expression \"1 +\"",
        ),
        (
            "<xsl:value-of select='x:item'/>",
            "the prefix x is not declared",
        ),
        ("<xsl:value-of select='$x'/>", "there is no variable $x"),
        ("<xsl:value-of select='1 2'/>", "2 is not expected"),
        ("<xsl:value-of select='\"a'/>", "a text has no end"),
        (
            "<xsl:value-of select='namespace::*'/>",
            "the axis namespace",
        ),
        ("<xsl:value-of select='(1)/a'/>", "needs a node"),
        ("<xsl:for-each/>", "<xsl:for-each> has no select"),
        ("<xsl:call-template name='x'/>", "there is no template x"),
        ("<xsl:element name='a b'/>", "\"a b\" is not a name"),
        (
            "<p>x<xsl:attribute name='y'/></p>",
            "the attribute y is not at the start",
        ),
        ("<p title='{1'/>", "has a { without a }"),
        ("<p title='1}'/>", "has a } without a {"),
        (
            "<xsl:text disable-output-escaping='yes'>a</xsl:text>",
            "disable-output-escaping",
        ),
        ("<xsl:message terminate='yes'>stop</xsl:message>", "stop"),
    ] {
        assert_error(body, "", message);
    }
    assert_error("", "<xsl:key name='a' match='b' use='c'/>", "<xsl:key>");
    assert_error("", "<xsl:import href='a.xsl'/>", "<xsl:import>");
    assert_error("", "<xsl:template match='key(1)'/>", "pattern");
    let error = |style: &str| transform(style, OUTLINE).expect_err(style);
    assert!(error("<x>\n&none;</x>").contains("2:"));
    assert_eq!(error("<x/>"), "it is not an XSLT style sheet");
}
