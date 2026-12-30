import java.util.*;
import java.util.concurrent.ConcurrentHashMap;

/** Hash tables under bad hashes, growth, removal while iterating, and interned text. */
public class Hashing {
    static class Bad implements Comparable<Bad> { final int v; Bad(int v) { this.v = v; } @Override public int hashCode() { return v % 3; } @Override public boolean equals(Object o) { return o instanceof Bad && ((Bad) o).v == v; } @Override public int compareTo(Bad o) { return Integer.compare(v, o.v); } }
    static class Worse { final int v; Worse(int v) { this.v = v; } @Override public int hashCode() { return 7; } @Override public boolean equals(Object o) { return o instanceof Worse && ((Worse) o).v == v; } }

    static String mix(Map<Object, Integer> m, java.util.function.IntFunction<Object> key, int n) {
        for (int i = 0; i < n; i++) m.put(key.apply(i), i);
        for (int i = 0; i < n; i += 3) m.remove(key.apply(i));
        for (int i = 0; i < n; i += 2) m.merge(key.apply(i), 1000, Integer::sum);
        for (Iterator<Map.Entry<Object, Integer>> it = m.entrySet().iterator(); it.hasNext(); ) { Map.Entry<Object, Integer> e = it.next(); if (e.getValue() % 5 == 0) it.remove(); else if (e.getValue() % 7 == 0) e.setValue(-e.getValue()); }
        long s = 0, k = 0; for (int i = 0; i < n; i++) { Integer v = m.get(key.apply(i)); if (v != null) { s = s * 31 + v; k++; } } return m.size() + " " + k + " " + s + " " + m.containsKey(key.apply(-5));
    }

    public static void main(String[] args) {
        List<Map<Object, Integer>> maps = List.of(new HashMap<>(), new HashMap<>(2, 4f), new LinkedHashMap<>(), new ConcurrentHashMap<>(), new Hashtable<>());
        for (Map<Object, Integer> m : maps) { System.out.println(mix(m, i -> "key" + i, 3000)); m.clear(); System.out.println(mix(m, Bad::new, 600)); m.clear(); System.out.println(mix(m, Worse::new, 200)); m.clear(); System.out.println(mix(m, i -> (long) i << 32 | i, 2000)); }
        System.out.println(mix(new TreeMap<>(), i -> i * 7919 % 10007, 3000));
        String a = "in", b = "tern", c = (a + b).intern(), d = "intern"; System.out.println((c == d) + " " + ((a + b) == d) + " " + ("in" + "tern" == d) + " " + new String("intern").equals(d) + (new String("intern") == d) + " " + "Aa".hashCode() + "BB".hashCode() + "".hashCode() + " " + "hash\u00e4\ud83d\ude00".hashCode()); Set<String> same = new HashSet<>(); for (int i = 0; i < 1 << 10; i++) { StringBuilder s = new StringBuilder(); for (int k = 0; k < 10; k++) s.append((i >> k & 1) == 0 ? "Aa" : "BB"); same.add(s.toString()); } System.out.println(same.size() + " " + same.stream().map(String::hashCode).distinct().count());
        HashMap<Integer, Integer> m = new HashMap<>(); for (int i = 0; i < 100; i++) m.put(i, i); try { for (Integer k : m.keySet()) if (k == 50) m.put(1000, 1); System.out.println("missed"); } catch (ConcurrentModificationException e) { System.out.println("changed"); } try { m.computeIfAbsent(5000, k -> { m.put(6000, 1); return 1; }); System.out.println("missed"); } catch (ConcurrentModificationException e) { System.out.println("inside"); } m.keySet().removeIf(k -> k > 3); m.values().remove(2); System.out.println(m + " " + m.hashCode() + m.entrySet().contains(Map.entry(1, 1)) + m.equals(Map.of(0, 0, 1, 1, 3, 3)) + " " + new HashMap<>(Map.of("k", 1)).putIfAbsent("k", 2) + m.replace(1, 9) + m.replace(1, 9, 8) + m.getOrDefault(77, -1) + m.compute(3, (k, v) -> null)); LinkedHashMap<String, Integer> l = new LinkedHashMap<>(); for (String s : "the cat the dog a cat".split(" ")) l.merge(s, 1, Integer::sum); System.out.println(l + " " + Collections.unmodifiableMap(l).keySet() + " " + Objects.hash("a", 1, null, 2.5) + " " + List.of(1, 2).hashCode() + Set.of(1, 2).hashCode() + Arrays.hashCode(new int[] {1, 2}) + Map.of(1, 2).hashCode() + Optional.of(3).hashCode() + new AbstractMap.SimpleEntry<>(1, 2).hashCode());
    }
}
