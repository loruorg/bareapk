import java.io.*;
import java.util.*;
import javax.xml.parsers.*;
import org.w3c.dom.*;
import org.xml.sax.*;
import org.xml.sax.helpers.DefaultHandler;

/** SAX and DOM. */
public class Xml {
    static final String TEXT = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE list [<!ENTITY who \"world\"><!ATTLIST item kind CDATA \"plain\">]>\n"
            + "<list xmlns=\"urn:a\" xmlns:b=\"urn:b\" b:x=\"1 &lt; 2\">\n  <!-- note -->\n  <item id='1'>hello &who; &#65;&#x20ac;</item>\n"
            + "  <b:item id=\"2\" kind='other'><![CDATA[<raw> & more]]></b:item>\n  <empty/>\n<?go now?></list>";

    static class Show extends DefaultHandler {
        final StringBuilder out = new StringBuilder();
        final StringBuilder text = new StringBuilder();
        // The order at the end of one element is free.
        final TreeSet<String> ended = new TreeSet<>();
        void flush() { if (text.length() > 0) { out.append("[" + text.toString().replace("\n", "\\n") + "]"); text.setLength(0); } }
        @Override public void startDocument() { out.append("start "); }
        @Override public void endDocument() { flush(); out.append(" " + ended + " end"); }
        @Override public void startPrefixMapping(String prefix, String uri) { flush(); out.append("+" + prefix + "=" + uri + " "); }
        @Override public void endPrefixMapping(String prefix) { flush(); ended.add(prefix); }
        @Override public void characters(char[] c, int start, int n) { text.append(c, start, n); }
        @Override public void processingInstruction(String t, String d) { flush(); out.append("?" + t + ":" + d); }
        @Override public void startElement(String uri, String local, String name, Attributes a) {
            flush();
            out.append("<" + uri + "|" + local + "|" + name);
            TreeMap<String, String> sorted = new TreeMap<>();
            for (int i = 0; i < a.getLength(); i++) sorted.put(a.getURI(i) + "|" + a.getLocalName(i) + "|" + a.getQName(i), a.getValue(i));
            out.append(" " + sorted + " " + a.getValue("id") + a.getIndex("nope") + a.getValue("urn:b", "x") + ">");
        }
        @Override public void endElement(String uri, String local, String name) { flush(); out.append("</" + name + ">"); }
    }

    static void dom(Node n, int depth) {
        String value = n.getNodeValue() == null ? "" : "=" + n.getNodeValue().trim().replace("\n", "\\n");
        System.out.println(" ".repeat(depth) + n.getNodeType() + " " + n.getNodeName() + value);
        for (Node c = n.getFirstChild(); c != null; c = c.getNextSibling()) if (n.getNodeType() != Node.DOCUMENT_TYPE_NODE) dom(c, depth + 1);
    }

    public static void main(String[] args) throws Exception {
        SAXParserFactory f = SAXParserFactory.newInstance();
        f.setNamespaceAware(true);
        for (int way = 0; way < 2; way++) {
            Show s = new Show();
            InputSource in = way == 0 ? new InputSource(new ByteArrayInputStream(TEXT.getBytes("UTF-8"))) : new InputSource(new StringReader(TEXT));
            f.newSAXParser().getXMLReader().setContentHandler(s);
            XMLReader r = f.newSAXParser().getXMLReader();
            r.setContentHandler(s);
            r.parse(in);
            System.out.println(s.out);
        }
        for (String bad : new String[] {"<a><b></a>", "<a>", "<a b='1' b='2'/>", "<a>&nope;</a>", "text", "<a/><b/>"}) {
            try {
                f.newSAXParser().parse(new ByteArrayInputStream(bad.getBytes()), new DefaultHandler() { @Override public void fatalError(SAXParseException e) throws SAXException { throw e; } });
                System.out.println("accepted " + bad);
            } catch (SAXParseException e) {
                System.out.println("refused " + bad + " line " + e.getLineNumber());
            }
        }
        StringBuilder big = new StringBuilder("<r>");
        for (int i = 0; i < 5000; i++) big.append("<e i='").append(i).append("'>t\u00e4").append(i).append("</e>");
        big.append("</r>");
        int[] sums = new int[2];
        f.newSAXParser().parse(new ByteArrayInputStream(big.toString().getBytes("UTF-8")), new DefaultHandler() {
            @Override public void startElement(String u, String l, String q, Attributes a) { if (a.getLength() > 0) sums[0] += Integer.parseInt(a.getValue(0)); }
            @Override public void characters(char[] c, int s, int n) { sums[1] += n; }
        });
        System.out.println(sums[0] + " " + sums[1]);

        DocumentBuilderFactory d = DocumentBuilderFactory.newInstance();
        Document doc = d.newDocumentBuilder().parse(new ByteArrayInputStream("<a x='1'><b>one</b><!--c--><b>two<i/>three</b></a>".getBytes()));
        dom(doc.getDocumentElement(), 0);
        NodeList list = doc.getElementsByTagName("b");
        System.out.println(list.getLength() + " " + list.item(1).getTextContent() + " " + doc.getDocumentElement().getAttribute("x"));
        Element made = doc.createElement("new");
        made.setAttribute("k", "v");
        doc.getDocumentElement().insertBefore(made, list.item(0));
        System.out.println(doc.getDocumentElement().getChildNodes().getLength() + " " + doc.getDocumentElement().getFirstChild().getNodeName());
    }
}
