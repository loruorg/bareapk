import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;
import java.util.stream.*;

/** Executors, futures and the collections for many threads. */
public class Concurrent1 {
    static int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
    static class Fib extends RecursiveTask<Integer> { final int n; Fib(int n) { this.n = n; } protected Integer compute() { if (n < 8) return fib(n); Fib a = new Fib(n - 1); a.fork(); return new Fib(n - 2).compute() + a.join(); } }

    public static void main(String[] args) throws Exception {
        ExecutorService pool = Executors.newFixedThreadPool(6);
        List<Callable<Integer>> jobs = new ArrayList<>();
        for (int i = 0; i < 40; i++) { int k = i; jobs.add(() -> k * k); }
        int sum = 0;
        for (Future<Integer> f : pool.invokeAll(jobs)) sum += f.get();
        System.out.println(sum + " " + (pool.invokeAny(jobs) >= 0));
        Future<?> bad = pool.submit(() -> { throw new IllegalStateException("inside"); });
        try { bad.get(); } catch (ExecutionException e) { System.out.println(e.getMessage() + " " + bad.isDone()); }
        CountDownLatch started = new CountDownLatch(1);
        Future<String> slow = pool.submit(() -> { started.countDown(); try { Thread.sleep(60_000); return "slept"; } catch (InterruptedException e) { return "woken"; } });
        started.await();
        try { slow.get(10, TimeUnit.MILLISECONDS); } catch (TimeoutException e) { System.out.println("timeout " + slow.cancel(true) + slow.isCancelled()); }
        ConcurrentHashMap<Integer, LongAdder> map = new ConcurrentHashMap<>();
        AtomicInteger max = new AtomicInteger();
        CountDownLatch done = new CountDownLatch(6);
        for (int w = 0; w < 6; w++) { int seed = w; pool.execute(() -> { Random r = new Random(seed); for (int i = 0; i < 5000; i++) { int k = r.nextInt(100); map.computeIfAbsent(k, x -> new LongAdder()).increment(); max.accumulateAndGet(k, Math::max); } done.countDown(); }); }
        done.await();
        System.out.println(map.size() + " " + map.values().stream().mapToLong(LongAdder::sum).sum() + " " + max + " " + map.reduceValuesToLong(10, LongAdder::sum, 0, Long::sum));
        pool.shutdown();
        System.out.println(pool.awaitTermination(10, TimeUnit.SECONDS) + " " + pool.isTerminated());
        try { pool.submit(() -> 1); } catch (RejectedExecutionException e) { System.out.println("rejected"); }
        ForkJoinPool fj = new ForkJoinPool(4);
        System.out.println(fj.invoke(new Fib(22)) + " " + ForkJoinPool.commonPool().submit(new Fib(15)).get() + " " + IntStream.range(0, 100_000).parallel().filter(x -> x % 3 == 0).asLongStream().sum());
        fj.shutdown();
        CompletableFuture<Integer> a = CompletableFuture.supplyAsync(() -> 20), b = CompletableFuture.supplyAsync(() -> 22);
        System.out.println(a.thenCombine(b, Integer::sum).thenApply(x -> "sum " + x).get() + " " + a.thenCompose(x -> CompletableFuture.supplyAsync(() -> x * 2)).join() + " " + CompletableFuture.supplyAsync(() -> { if (true) throw new RuntimeException("x"); return 1; }).exceptionally(e -> e.getClass().getSimpleName().length()).join() + " " + CompletableFuture.anyOf(CompletableFuture.completedFuture("any"), new CompletableFuture<>()).join() + " " + CompletableFuture.allOf(a, b).handle((v, e) -> e == null).join());
        ScheduledThreadPoolExecutor sched = new ScheduledThreadPoolExecutor(2);
        AtomicInteger ticks = new AtomicInteger(); CountDownLatch three = new CountDownLatch(3);
        ScheduledFuture<?> tick = sched.scheduleAtFixedRate(() -> { ticks.incrementAndGet(); three.countDown(); }, 1, 2, TimeUnit.MILLISECONDS);
        three.await(); tick.cancel(false);
        long before = System.nanoTime(); String late = sched.schedule(() -> "late", 20, TimeUnit.MILLISECONDS).get();
        System.out.println((ticks.get() >= 3) + " " + late + " " + (System.nanoTime() - before >= 20_000_000));
        sched.shutdownNow();
        BlockingQueue<Integer> q = new ArrayBlockingQueue<>(4); int[] got = new int[1];
        Thread producer = new Thread(() -> { try { for (int i = 1; i <= 500; i++) q.put(i); q.put(-1); } catch (InterruptedException e) { } });
        Thread consumer = new Thread(() -> { try { for (int v; (v = q.take()) >= 0; ) got[0] += v; } catch (InterruptedException e) { } });
        producer.start(); consumer.start(); producer.join(); consumer.join();
        System.out.println(got[0] + " " + q.offer(1) + q.poll(1, TimeUnit.MILLISECONDS) + q.poll(1, TimeUnit.MILLISECONDS));
        SynchronousQueue<String> hand = new SynchronousQueue<>(); new Thread(() -> { try { hand.put("over"); } catch (InterruptedException e) { } }).start(); System.out.println(hand.take());
        DelayQueue<Delayed> dq = new DelayQueue<>(); LinkedTransferQueue<Integer> tq = new LinkedTransferQueue<>(); tq.add(1); System.out.println(dq.poll() + " " + tq.poll());
        ConcurrentSkipListMap<Integer, Integer> skip = new ConcurrentSkipListMap<>(); IntStream.range(0, 2000).parallel().forEach(i -> skip.put(i * 7 % 2003, i)); System.out.println(skip.size() + " " + skip.firstKey() + " " + skip.floorKey(1001) + " " + skip.headMap(10).size());
        CopyOnWriteArrayList<Integer> cow = new CopyOnWriteArrayList<>(List.of(1, 2, 3)); for (Integer x : cow) cow.add(x * 10); System.out.println(cow);
        ConcurrentLinkedDeque<Integer> cd = new ConcurrentLinkedDeque<>(); IntStream.range(0, 100).parallel().forEach(cd::add); System.out.println(cd.stream().mapToInt(x -> x).sum());
        System.out.println(map.search(1, (k, v) -> k == 50 ? "found" : null) + " " + ConcurrentHashMap.newKeySet().add(1) + map.mappingCount());
    }
}
