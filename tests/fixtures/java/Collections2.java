import java.util.*;
import java.util.stream.*;

/** Sorted, linked and special collections, their views and their iterators. */
public class Collections2 {
    enum E { A, B, C, D }
    static <T> String fails(Runnable r) { try { r.run(); return "ok"; } catch (RuntimeException e) { return e.getClass().getSimpleName(); } }

    public static void main(String[] args) {
        TreeMap<Integer, String> t = new TreeMap<>();
        for (int i = 0; i < 20; i += 2) t.put(i, "v" + i);
        System.out.println(t.floorKey(5) + " " + t.ceilingKey(5) + " " + t.lowerEntry(4) + " " + t.higherKey(18) + " " + t.headMap(4, true) + t.tailMap(16) + t.subMap(3, 8).size() + t.descendingMap().firstKey() + t.pollFirstEntry() + t.lastEntry().getValue());
        NavigableMap<Integer, String> sub = t.subMap(4, true, 10, false);
        sub.put(5, "five"); sub.remove(8);
        System.out.println(sub + " " + t.size() + " " + fails(() -> sub.put(50, "x")) + " " + t.descendingKeySet().subSet(12, 4));
        t.merge(5, "!", String::concat); t.computeIfAbsent(7, k -> "seven"); t.computeIfPresent(4, (k, v) -> null); t.replaceAll((k, v) -> v.toUpperCase());
        System.out.println(t + " " + t.getOrDefault(4, "gone"));
        TreeSet<String> set = new TreeSet<>(String.CASE_INSENSITIVE_ORDER);
        Collections.addAll(set, "b", "A", "B", "c");
        System.out.println(set + " " + set.first() + set.descendingSet() + set.contains("C") + set.pollLast() + set.headSet("b", true));
        PriorityQueue<int[]> pq = new PriorityQueue<>((x, y) -> x[0] != y[0] ? Integer.compare(x[0], y[0]) : Integer.compare(y[1], x[1]));
        Random r = new Random(1);
        for (int i = 0; i < 50; i++) pq.add(new int[] {r.nextInt(10), i});
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < 10; i++) { int[] p = pq.poll(); sb.append(p[0]).append(':').append(p[1]).append(' '); }
        System.out.println(sb);
        ArrayDeque<Integer> dq = new ArrayDeque<>();
        for (int i = 0; i < 40; i++) { if (i % 3 == 0) dq.addFirst(i); else dq.addLast(i); if (i % 5 == 0) dq.pollLast(); }
        System.out.println(dq + " " + dq.peekFirst() + dq.peekLast() + dq.removeFirstOccurrence(4) + dq.size());
        LinkedHashMap<String, Integer> lru = new LinkedHashMap<>(16, 0.75f, true) { protected boolean removeEldestEntry(Map.Entry<String, Integer> e) { return size() > 3; } };
        lru.put("a", 1); lru.put("b", 2); lru.put("c", 3); lru.get("a"); lru.put("d", 4);
        System.out.println(lru);
        EnumMap<E, Integer> em = new EnumMap<>(E.class); em.put(E.C, 3); em.put(E.A, 1);
        EnumSet<E> es = EnumSet.complementOf(EnumSet.of(E.B)); es.removeIf(e -> e == E.D);
        System.out.println(em + " " + es + EnumSet.range(E.B, E.D) + EnumSet.noneOf(E.class) + em.containsKey(E.B));
        BitSet bits = new BitSet(); bits.set(1); bits.set(5, 9); bits.set(200); bits.flip(6);
        BitSet other = new BitSet(); other.set(5); other.set(7); BitSet and = (BitSet) bits.clone(); and.and(other);
        System.out.println(bits + " " + bits.cardinality() + bits.nextClearBit(5) + bits.previousSetBit(100) + bits.length() + and + Arrays.toString(and.toLongArray()) + bits.stream().sum());
        IdentityHashMap<String, Integer> id = new IdentityHashMap<>(); id.put(new String("k"), 1); id.put(new String("k"), 2);
        System.out.println(id.size() + " " + new HashMap<>(id).size());
        List<Integer> list = IntStream.range(0, 12).boxed().collect(Collectors.toCollection(ArrayList::new));
        ListIterator<Integer> it = list.listIterator(5);
        it.next(); it.remove(); it.previous(); it.set(99); it.add(77);
        List<Integer> part = list.subList(2, 6); part.replaceAll(x -> x * 2); part.remove(Integer.valueOf(154));
        System.out.println(list + " " + part + it.nextIndex() + list.indexOf(99) + list.lastIndexOf(0));
        System.out.println(fails(() -> { for (Integer x : list) if (x == 6) list.remove(x); }) + fails(() -> List.of(1).add(2)) + fails(() -> Collections.unmodifiableMap(em).clear()) + fails(() -> List.of((Object) null)) + fails(() -> new ArrayList<>().iterator().next()) + fails(() -> Collections.emptyList().add(null)) + fails(() -> new ArrayDeque<>().add(null)) + fails(() -> new TreeMap<String, String>().put(null, "")) + fails(() -> new ArrayList<>(List.of(1)).get(1)));
        LinkedList<Integer> ll = new LinkedList<>(List.of(1, 2, 3)); ll.addFirst(0); ll.add(2, 9); ll.removeLast(); Collections.rotate(ll, 1); Collections.swap(ll, 0, 1);
        System.out.println(ll + " " + ll.indexOf(9) + Collections.frequency(ll, 9) + Collections.nCopies(3, "n") + Collections.disjoint(ll, List.of(5)) + Collections.min(ll));
        List<Integer> shuffled = new ArrayList<>(list); Collections.shuffle(shuffled, new Random(3)); Collections.reverse(shuffled);
        System.out.println(shuffled + " " + Collections.binarySearch(List.of(1, 3, 5), 4) + " " + Map.entry("k", 1) + new AbstractMap.SimpleEntry<>("a", null) + Collections.singletonMap(1, 2) + Collections.checkedList(new ArrayList<>(List.of(1)), Integer.class));
        Map<Integer, Integer> h = new HashMap<>();
        for (int i = 0; i < 3000; i++) h.merge(i * 31 % 1000, 1, Integer::sum);
        for (int i = 0; i < 500; i++) h.remove(i * 2);
        System.out.println(h.size() + " " + h.values().stream().mapToInt(x -> x).sum() + " " + h.keySet().stream().limit(5).collect(Collectors.toList()) + h.equals(new TreeMap<>(h)) + h.hashCode());
        Spliterator<Integer> sp = list.spliterator(); Spliterator<Integer> half = sp.trySplit(); int[] sums = new int[2]; half.forEachRemaining(x -> sums[0] += x); sp.forEachRemaining(x -> sums[1] += x);
        System.out.println(sums[0] + " " + sums[1] + " " + sp.hasCharacteristics(Spliterator.SIZED));
    }
}
