import java.util.*;
import java.util.function.*;
import java.util.stream.*;

/** Lists, maps, sets, queues and their iteration orders. */
public class Collections1 {
    public static void main(String[] args) {
        List<Integer> list = new ArrayList<>();
        for (int i = 0; i < 20; i++) list.add(i * 37 % 19);
        System.out.println(list + " " + list.indexOf(5) + list.lastIndexOf(0) + list.contains(18));
        Collections.sort(list); System.out.println(list);
        list.sort(Comparator.reverseOrder()); System.out.println(list.subList(3, 8));
        Collections.shuffle(list, new Random(42)); System.out.println(list);
        list.removeIf(x -> x % 2 == 0); list.replaceAll(x -> x * x); System.out.println(list + " " + Collections.max(list) + Collections.min(list) + Collections.frequency(list, 1));
        Collections.reverse(list); Collections.swap(list, 0, 1); Collections.rotate(list, 3); System.out.println(list + "" + Collections.nCopies(3, "x") + Collections.binarySearch(List.of(1, 3, 5), 4));
        LinkedList<String> linked = new LinkedList<>(List.of("b", "c")); linked.addFirst("a"); linked.addLast("d"); linked.add(2, "x"); linked.removeLastOccurrence("c");
        ListIterator<String> it = linked.listIterator(); while (it.hasNext()) { String s = it.next(); if (s.equals("x")) it.set("y"); if (s.equals("b")) it.add("b2"); }
        System.out.println(linked + linked.peekFirst() + linked.pollLast() + linked.pop());
        Map<String, Integer> hash = new HashMap<>();
        for (String w : "the quick brown fox jumps over the lazy dog and the cat sat on the mat with a hat".split(" ")) hash.merge(w, 1, Integer::sum);
        System.out.println(hash); System.out.println(new TreeMap<>(hash)); System.out.println(hash.keySet() + "" + hash.values());
        hash.computeIfAbsent("new", k -> 9); hash.computeIfPresent("the", (k, v) -> v * 10); hash.compute("fox", (k, v) -> null); hash.putIfAbsent("dog", 100);
        System.out.println(hash.getOrDefault("none", -1) + " " + hash.get("the") + hash.containsKey("fox") + hash.containsValue(9) + hash.size());
        Map<Integer, String> big = new HashMap<>(); for (int i = 0; i < 2000; i++) big.put(i * 7919, "v" + i); for (int i = 0; i < 2000; i += 3) big.remove(i * 7919);
        long sum = 0; for (Map.Entry<Integer, String> e : big.entrySet()) sum = sum * 31 + e.getKey() + e.getValue().hashCode(); System.out.println(big.size() + " " + sum);
        TreeMap<String, Integer> tree = new TreeMap<>(hash); System.out.println(tree.firstKey() + tree.lastEntry() + tree.headMap("dog", true) + tree.tailMap("the") + tree.floorKey("e") + tree.higherKey("on") + tree.descendingMap().firstKey());
        LinkedHashMap<Integer, Integer> lru = new LinkedHashMap<>(16, .75f, true) { protected boolean removeEldestEntry(Map.Entry<Integer, Integer> e) { return size() > 3; } };
        for (int i = 0; i < 5; i++) { lru.put(i, i); lru.get(2); } System.out.println(lru);
        Set<Object> set = new HashSet<>(Arrays.asList(1, "1", 1L, 'x', null, 2.0)); System.out.println(set.size() + "" + set.contains(null) + set.contains(1) + set.remove("1") + set.size());
        TreeSet<Integer> ts = new TreeSet<>(List.of(5, 1, 9, 3)); System.out.println(ts + "" + ts.ceiling(4) + ts.lower(5) + ts.descendingSet() + ts.subSet(1, false, 9, false) + ts.pollFirst());
        PriorityQueue<int[]> pq = new PriorityQueue<>((x, y) -> x[1] - y[1]); for (int i = 0; i < 10; i++) pq.add(new int[] {i, i * 13 % 10}); StringBuilder o = new StringBuilder(); while (!pq.isEmpty()) o.append(pq.poll()[0]); System.out.println(o);
        ArrayDeque<Integer> dq = new ArrayDeque<>(); for (int i = 0; i < 40; i++) { dq.push(i); if (i % 3 == 0) dq.pollLast(); } System.out.println(dq);
        BitSet bits = new BitSet(); for (int i = 0; i < 200; i += 7) bits.set(i); bits.flip(0, 10); System.out.println(bits + " " + bits.cardinality() + bits.nextClearBit(1) + Arrays.toString(bits.toLongArray()));
        System.out.println(List.of(1, 2, 3) + "" + List.copyOf(ts) + Collections.unmodifiableMap(new TreeMap<>(Map.of("a", 1))) + Collections.emptyList());
        int[] arr = new Random(7).ints(50, 0, 1000).toArray(); int[] copy = arr.clone(); Arrays.sort(copy); System.out.println(Arrays.toString(copy) + Arrays.binarySearch(copy, copy[20]) + Arrays.stream(arr).sum());
        Integer[] boxed = Arrays.stream(arr).boxed().toArray(Integer[]::new); Arrays.sort(boxed, Comparator.comparing((Integer x) -> x % 10).thenComparing(Comparator.reverseOrder())); System.out.println(Arrays.toString(boxed));
        System.out.println(Arrays.equals(arr, arr.clone()) + "" + Arrays.hashCode(arr) + Arrays.deepToString(new int[][] {{1}, {2, 3}}) + Arrays.asList(1, 2).hashCode() + Arrays.compare(new int[] {1, 2}, new int[] {1, 3}) + Arrays.mismatch(new int[] {1, 2}, new int[] {1, 3}));
        String[] words = {"pear", "Apple", "fig", "banana"}; Arrays.sort(words, String.CASE_INSENSITIVE_ORDER); System.out.println(String.join(",", words)); Arrays.sort(words, Comparator.comparingInt(String::length).thenComparing(Function.identity())); System.out.println(String.join(",", words));
        int[] f = new int[5]; Arrays.fill(f, 1, 4, 7); Arrays.setAll(f, i -> f[i] + i); System.out.println(Arrays.toString(f) + Arrays.toString(Arrays.copyOfRange(f, 3, 7)));
        Iterator<Map.Entry<String, Integer>> ei = tree.entrySet().iterator(); while (ei.hasNext()) if (ei.next().getValue() == 1) ei.remove(); System.out.println(tree);
        IdentityHashMap<String, Integer> id = new IdentityHashMap<>(); id.put(new String("k"), 1); id.put(new String("k"), 2); System.out.println(id.size());
        WeakHashMap<Object, String> weak = new WeakHashMap<>(); Object key = new Object(); weak.put(key, "v"); System.out.println(weak.get(key));
        StringJoiner j = new StringJoiner(", ", "{", "}"); j.setEmptyValue("none"); System.out.println(j); j.add("a").add("b"); System.out.println(j);
        System.out.println(new Scanner("12 abc 3.5\nline two").useLocale(Locale.ROOT).nextInt() + " " + new StringTokenizer("a b;c", " ;").countTokens() + " " + Optional.of(3).map(x -> x + 1).filter(x -> x > 3).orElse(0) + Optional.empty());
    }
}
