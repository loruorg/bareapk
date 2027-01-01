package com.example.facts;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import org.json.JSONException;
import org.json.JSONObject;

/** What each way to ask has answered. An answer is a text in the form that all ways of its fact share. */
final class Table {
    /** One way to ask. */
    interface Ask {
        Object now() throws Throwable;
    }

    private final Map<String, Map<String, String>> facts = new LinkedHashMap<>();
    private final Map<String, String> texts = new LinkedHashMap<>();

    /** Asks for a fact in one way. A way that the phone refuses counts with the kind of its refusal. */
    synchronized void ask(String fact, String way, Ask ask) {
        String answer;
        try {
            Object now = ask.now();
            if (now == null) {
                return;
            }
            answer = now.toString();
        } catch (Throwable t) {
            answer = "! " + t.getClass().getSimpleName();
        }
        facts.computeIfAbsent(fact, f -> new LinkedHashMap<>()).put(way, answer);
    }

    /** Keeps what another process has answered in the same way, if that differs. Gives if it was the same. */
    synchronized boolean beside(String process, String fact, String way, String answer) {
        Map<String, String> ways = facts.computeIfAbsent(fact, f -> new LinkedHashMap<>());
        if (answer.equals(ways.get(way))) {
            return true;
        }
        ways.put(process + ", " + way, answer);
        return false;
    }

    /** A text in which the name of the program could be left. */
    synchronized void text(String where, Ask ask) {
        try {
            Object now = ask.now();
            if (now != null) {
                texts.put(where, now.toString());
            }
        } catch (Throwable t) {
            texts.put(where, "! " + t);
        }
    }

    /** The facts with more than one answer. Refusals are no answer. */
    synchronized List<String> red() {
        List<String> out = new ArrayList<>();
        facts.forEach((fact, ways) -> {
            long answers = ways.values().stream().filter(a -> !a.startsWith("! ")).distinct().count();
            if (answers > 1) {
                out.add(fact + " " + ways);
            }
        });
        return out;
    }

    /** One line of JSON for each answer and for each text. */
    synchronized String lines() throws JSONException {
        StringBuilder out = new StringBuilder();
        for (Map.Entry<String, Map<String, String>> fact : facts.entrySet()) {
            for (Map.Entry<String, String> way : fact.getValue().entrySet()) {
                out.append(new JSONObject().put("fact", fact.getKey()).put("way", way.getKey())
                        .put("answer", way.getValue())).append('\n');
            }
        }
        for (Map.Entry<String, String> text : texts.entrySet()) {
            out.append(new JSONObject().put("where", text.getKey()).put("text", text.getValue())).append('\n');
        }
        return out.toString();
    }
}
