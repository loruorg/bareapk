package com.bareapk;

import java.util.ArrayList;
import java.util.Base64;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.function.Function;

/** A small reader and writer, so that the package needs no other package. */
final class Json {
    private final String text;
    private int at;

    private Json(String text) {
        this.text = text;
    }

    static Object parse(String text) {
        Json json = new Json(text);
        Object value = json.value();
        json.space();
        if (json.at != text.length()) throw json.wrong();
        return value;
    }

    private IllegalArgumentException wrong() {
        return new IllegalArgumentException("wrong JSON at character " + at);
    }

    private void space() {
        while (at < text.length() && Character.isWhitespace(text.charAt(at))) at++;
    }

    private char peek() {
        space();
        if (at >= text.length()) throw wrong();
        return text.charAt(at);
    }

    private boolean take(char wanted) {
        if (peek() != wanted) return false;
        at++;
        return true;
    }

    private void need(char wanted) {
        if (!take(wanted)) throw wrong();
    }

    private Object word(String word, Object value) {
        if (!text.startsWith(word, at)) throw wrong();
        at += word.length();
        return value;
    }

    private Object value() {
        switch (peek()) {
            case '{':
                at++;
                Map<String, Object> map = new LinkedHashMap<>();
                if (take('}')) return map;
                do {
                    space();
                    String name = string();
                    need(':');
                    map.put(name, value());
                } while (take(','));
                need('}');
                return map;
            case '[':
                at++;
                List<Object> list = new ArrayList<>();
                if (take(']')) return list;
                do {
                    list.add(value());
                } while (take(','));
                need(']');
                return list;
            case '"':
                return string();
            case 't':
                return word("true", true);
            case 'f':
                return word("false", false);
            case 'n':
                return word("null", null);
            default:
                return number();
        }
    }

    private Object number() {
        int start = at;
        while (at < text.length() && "+-.eE0123456789".indexOf(text.charAt(at)) >= 0) at++;
        String number = text.substring(start, at);
        if (number.isEmpty()) throw wrong();
        return number.matches("-?\\d{1,18}") ? (Object) Long.valueOf(number) : (Object) Double.valueOf(number);
    }

    private String string() {
        need('"');
        StringBuilder result = new StringBuilder();
        while (at < text.length()) {
            char letter = text.charAt(at++);
            if (letter == '"') return result.toString();
            if (letter != '\\') {
                result.append(letter);
                continue;
            }
            if (at >= text.length()) break;
            char escape = text.charAt(at++);
            switch (escape) {
                case 'b' -> result.append('\b');
                case 'f' -> result.append('\f');
                case 'n' -> result.append('\n');
                case 'r' -> result.append('\r');
                case 't' -> result.append('\t');
                case 'u' -> {
                    if (at + 4 > text.length()) throw wrong();
                    result.append((char) Integer.parseInt(text.substring(at, at + 4), 16));
                    at += 4;
                }
                default -> result.append(escape);
            }
        }
        throw wrong();
    }

    static String write(Object value) {
        StringBuilder out = new StringBuilder();
        write(value, out);
        return out.toString();
    }

    private static void write(Object value, StringBuilder out) {
        if (value == null || value instanceof Boolean || value instanceof Number) {
            out.append(value);
        } else if (value instanceof Map<?, ?> map) {
            String comma = "{";
            for (Map.Entry<?, ?> entry : map.entrySet()) {
                out.append(comma);
                write(entry.getKey().toString(), out);
                out.append(':');
                write(entry.getValue(), out);
                comma = ",";
            }
            out.append(map.isEmpty() ? "{}" : "}");
        } else if (value instanceof List<?> list) {
            String comma = "[";
            for (Object item : list) {
                out.append(comma);
                write(item, out);
                comma = ",";
            }
            out.append(list.isEmpty() ? "[]" : "]");
        } else {
            out.append('"');
            for (char letter : value.toString().toCharArray()) {
                if (letter == '"' || letter == '\\') out.append('\\').append(letter);
                else if (letter < ' ') out.append(String.format("\\u%04x", (int) letter));
                else out.append(letter);
            }
            out.append('"');
        }
    }

    @SuppressWarnings("unchecked")
    static Map<String, Object> object(Object value) {
        return (Map<String, Object>) value;
    }

    static Object field(Object value, String name) {
        return object(value).get(name);
    }

    static String text(Object value, String name) {
        return (String) field(value, name);
    }

    static byte[] bytes(Object value, String name) {
        String text = text(value, name);
        return text == null ? null : Base64.getDecoder().decode(text);
    }

    static boolean bool(Object value, String name) {
        return Boolean.TRUE.equals(field(value, name));
    }

    /** The only field of an object. */
    static boolean flag(Object value) {
        return object(value).containsValue(true);
    }

    static long number(Object value, String name) {
        return field(value, name) instanceof Number number ? number.longValue() : 0;
    }

    static int integer(Object value, String name) {
        return (int) number(value, name);
    }

    static <T> List<T> list(Object value, Function<Object, T> read) {
        return value == null ? List.of() : ((List<?>) value).stream().map(item -> read.apply(item)).toList();
    }

    static Object picture(Object value) {
        return value instanceof Map<?, ?> map && map.get("png") instanceof String png ? Base64.getDecoder().decode(png) : value;
    }
}
