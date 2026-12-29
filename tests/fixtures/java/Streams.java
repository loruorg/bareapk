import java.util.*;
import java.util.function.*;
import java.util.stream.*;

/** Streams and collectors, also parallel ones whose result does not depend on order. */
public class Streams {
    record Person(String name, int age, String city) {}

    public static void main(String[] args) {
        List<Person> people = List.of(new Person("Ann", 31, "Oslo"), new Person("Bob", 25, "Rome"), new Person("Cid", 42, "Oslo"), new Person("Dee", 25, "Bern"), new Person("Eve", 31, "Rome"));
        System.out.println("" + people.stream().filter(p -> p.age() > 26).map(Person::name).collect(Collectors.joining(",", "<", ">")));
        System.out.println("" + people.stream().collect(Collectors.groupingBy(Person::city, TreeMap::new, Collectors.mapping(Person::name, Collectors.toList()))));
        System.out.println("" + people.stream().collect(Collectors.partitioningBy(p -> p.age() > 30, Collectors.counting())));
        System.out.println("" + people.stream().sorted(Comparator.comparingInt(Person::age).thenComparing(Person::name, Comparator.reverseOrder())).map(Person::name).toList());
        System.out.println("" + people.stream().collect(Collectors.toMap(Person::name, Person::age, (a, b) -> a, LinkedHashMap::new)));
        System.out.println("" + people.stream().mapToInt(Person::age).summaryStatistics());
        System.out.println("" + people.stream().collect(Collectors.averagingInt(Person::age)) + " " + people.stream().map(Person::age).reduce(0, Integer::sum));
        System.out.println("" + IntStream.rangeClosed(1, 5).mapToObj(i -> "x".repeat(i)).collect(Collectors.toList()));
        System.out.println("" + IntStream.range(0, 1000).parallel().filter(i -> i % 7 == 0).sum() + " " + LongStream.rangeClosed(1, 20).reduce(1, (a, b) -> a * b));
        System.out.println("" + Stream.iterate(1, x -> x * 3).limit(8).map(String::valueOf).collect(Collectors.joining(" ")) + Stream.iterate(1, x -> x < 50, x -> x * 2).toList());
        System.out.println("" + Stream.of(List.of(1, 2), List.of(3), List.<Integer>of()).flatMap(List::stream).map(x -> x * 2).toList());
        System.out.println("" + Stream.of("b", "a", "c", "a").distinct().sorted().skip(1).findFirst().get() + Stream.of(1, 2, 3, 4, 5).takeWhile(x -> x < 4).dropWhile(x -> x < 2).toList());
        System.out.println("" + Stream.of(5, 3, 8).max(Comparator.naturalOrder()).get() + " " + Stream.of(1, 2).anyMatch(x -> x > 1) + Stream.of(1, 2).allMatch(x -> x > 1) + Stream.of(1, 2).noneMatch(x -> x > 5));
        System.out.println("" + DoubleStream.of(1.5, 2.5).map(Math::sqrt).sum() + " " + IntStream.of(3, 1, 2).boxed().sorted(Collections.reverseOrder()).toList());
        List<String> peeked = new ArrayList<>();
        long c = Stream.of("one", "two", "three").peek(peeked::add).filter(s -> s.length() > 3).count();
        System.out.println(c + " " + peeked);
        System.out.println("" + IntStream.range(0, 100_000).parallel().mapToObj(i -> i % 10).collect(Collectors.groupingByConcurrent(x -> x, Collectors.counting())).values());
        System.out.println("" + Arrays.stream(new int[] {3, 1, 2}).mapToObj(Integer::toString).collect(Collectors.collectingAndThen(Collectors.toList(), l -> { Collections.sort(l); return l; })));
        Supplier<Stream<Integer>> s = () -> Stream.of(1, 2, 3, 4);
        System.out.println(s.get().collect(Collectors.summingInt(x -> x)) + "" + s.get().mapMulti((Integer x, Consumer<Object> k) -> { if (x % 2 == 0) { k.accept(x); k.accept(-x); } }).toList());
        BiFunction<Integer, Integer, Integer> add = Integer::sum; Function<Integer, Integer> twice = x -> x * 2; UnaryOperator<String> up = String::toUpperCase;
        System.out.println(add.andThen(twice).apply(3, 4) + " " + twice.compose((String t) -> t.length()).apply("four") + up.apply("u") + Function.<Integer>identity().apply(9) + Predicate.not(String::isEmpty).test(""));
        System.out.println(new Random(5).ints(5, 0, 100).boxed().toList() + "" + new Random(5).doubles(2).boxed().toList() + "abc".chars().sum());
        int[][] matrix = IntStream.range(0, 3).mapToObj(i -> IntStream.range(0, 3).map(j -> i * j).toArray()).toArray(int[][]::new);
        System.out.println(Arrays.deepToString(matrix) + Stream.concat(Stream.of(1), Stream.of(2)).toList() + Collectors.toSet().characteristics());
    }
}
