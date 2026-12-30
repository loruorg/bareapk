import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;
import java.util.concurrent.locks.*;

/** Threads, monitors, interrupts and `java.util.concurrent`. Each result is the same for each order of events. */
public class Threads {
    static int plain;
    static final Object lock = new Object();
    static volatile boolean flag;
    static synchronized void inc() { plain++; }
    interface Body { void run() throws Exception; }
    static Thread go(Body b) { Thread t = new Thread(() -> { try { b.run(); } catch (Exception e) { throw new RuntimeException(e); } }); t.start(); return t; }

    /** Its fields have the names of private ones of `Thread`, which stay fields of their own. */
    static class Shadow extends Thread {
        final Object lock = new Object();
        final String name = "none";
        final long tid = -1;
        @Override public void run() { synchronized (lock) { System.out.println("shadow " + name + " " + tid + " " + getName()); } }
    }

    public static void main(String[] args) throws Exception {
        // Nothing has collected garbage yet, and there is nothing to finalize.
        System.runFinalization();
        Thread shadow = new Shadow(); shadow.setName("own"); shadow.start(); shadow.join(); System.out.println(shadow.isAlive());
        List<Thread> ts = new ArrayList<>();
        for (int i = 0; i < 8; i++) ts.add(go(() -> { for (int j = 0; j < 20000; j++) { inc(); synchronized (lock) { synchronized (lock) { counts[0]++; } } } }));
        for (Thread t : ts) t.join();
        System.out.println(plain + " " + counts[0]);
        // Ping-pong by wait and notify.
        StringBuffer out = new StringBuffer(); boolean[] turn = {true};
        Thread a = go(() -> { for (int i = 0; i < 5; i++) synchronized (lock) { while (!turn[0]) lock.wait(); out.append('a'); turn[0] = false; lock.notifyAll(); } });
        Thread b = go(() -> { for (int i = 0; i < 5; i++) synchronized (lock) { while (turn[0]) lock.wait(); out.append('b'); turn[0] = true; lock.notifyAll(); } });
        a.join(); b.join(); System.out.println(out);
        Thread sleeper = new Thread(() -> { try { Thread.sleep(100_000); } catch (InterruptedException e) { System.out.println("interrupted " + Thread.currentThread().isInterrupted()); } });
        sleeper.start(); while (sleeper.getState() != Thread.State.TIMED_WAITING) Thread.onSpinWait(); sleeper.interrupt(); sleeper.join(); System.out.println(sleeper.getState() + " " + sleeper.isAlive());
        Thread waiter = new Thread(() -> { synchronized (lock) { try { lock.wait(); } catch (InterruptedException e) { System.out.println("wait interrupted"); } } });
        waiter.start(); while (waiter.getState() != Thread.State.WAITING) Thread.onSpinWait(); waiter.interrupt(); waiter.join();
        Thread parked = new Thread(() -> { while (!flag) LockSupport.park(); System.out.println("unparked"); }); parked.start(); flag = true; LockSupport.unpark(parked); parked.join();
        synchronized (lock) { long t = System.nanoTime(); lock.wait(20); System.out.println(System.nanoTime() - t >= 19_000_000); }
        try { lock.notify(); } catch (IllegalMonitorStateException e) { System.out.println("not owner"); }
        Thread.currentThread().interrupt(); System.out.println(Thread.interrupted() + " " + Thread.interrupted()); Thread.currentThread().interrupt(); try { Thread.sleep(1); } catch (InterruptedException e) { System.out.println("at once"); }
        ExecutorService pool = Executors.newFixedThreadPool(4); List<Future<Integer>> fs = new ArrayList<>(); for (int i = 0; i < 20; i++) { int n = i; fs.add(pool.submit(() -> n * n)); } int sum = 0; for (Future<Integer> f : fs) sum += f.get(); System.out.println(sum);
        System.out.println(pool.invokeAll(List.of(() -> "x", () -> "y")).stream().map(f -> { try { return f.get(); } catch (Exception e) { return "?"; } }).toList()); Future<?> bad = pool.submit(() -> { throw new IllegalStateException("task"); }); try { bad.get(); } catch (ExecutionException e) { System.out.println(e.getCause()); }
        pool.shutdown(); System.out.println(pool.awaitTermination(5, TimeUnit.SECONDS) + " " + pool.isTerminated());
        ScheduledExecutorService sched = Executors.newScheduledThreadPool(1); CountDownLatch ticks = new CountDownLatch(3); sched.scheduleAtFixedRate(ticks::countDown, 1, 2, TimeUnit.MILLISECONDS); System.out.println(ticks.await(5, TimeUnit.SECONDS) + " " + sched.schedule(() -> 7, 3, TimeUnit.MILLISECONDS).get()); sched.shutdownNow();
        System.out.println(new ForkJoinPool(4).invoke(new Fib(18)) + " " + ForkJoinPool.commonPool().submit(new Fib(15)).get());
        CompletableFuture<String> cf = CompletableFuture.supplyAsync(() -> 20).thenApplyAsync(x -> x + 1).thenCombine(CompletableFuture.supplyAsync(() -> 2), (x, y) -> x * y).thenApply(Object::toString); System.out.println(cf.get() + CompletableFuture.supplyAsync(() -> { if (true) throw new RuntimeException("cf"); return 1; }).exceptionally(e -> e.getCause() == null ? -1 : -2).get());
        AtomicInteger ai = new AtomicInteger(); AtomicLong al = new AtomicLong(); LongAdder adder = new LongAdder(); AtomicReference<String> ar = new AtomicReference<>("a"); ConcurrentHashMap<Integer, Integer> chm = new ConcurrentHashMap<>(); ts.clear();
        for (int i = 0; i < 6; i++) ts.add(go(() -> { for (int j = 0; j < 5000; j++) { ai.incrementAndGet(); al.addAndGet(j); adder.increment(); chm.merge(j % 100, 1, Integer::sum); } })); for (Thread t : ts) t.join();
        System.out.println(ai + " " + al + " " + adder + " " + chm.size() + " " + chm.values().stream().mapToInt(x -> x).sum() + ar.compareAndSet("a", "b") + ar + ai.getAndUpdate(x -> 5) + ai.accumulateAndGet(3, Math::max));
        ReentrantLock rl = new ReentrantLock(true); Condition cond = rl.newCondition(); int[] box = {0}; Thread c = go(() -> { rl.lock(); try { while (box[0] == 0) cond.await(); System.out.println("got " + box[0]); } finally { rl.unlock(); } }); rl.lock(); box[0] = 9; cond.signalAll(); rl.unlock(); c.join(); System.out.println(rl.tryLock() + " " + rl.isHeldByCurrentThread() + rl.getHoldCount());
        ReadWriteLock rw = new ReentrantReadWriteLock(); rw.readLock().lock(); rw.readLock().lock(); System.out.println(((ReentrantReadWriteLock) rw).getReadLockCount()); StampedLock sl = new StampedLock(); long st = sl.tryOptimisticRead(); System.out.println(sl.validate(st)); long wst = sl.writeLock(); System.out.println(sl.validate(st)); sl.unlockWrite(wst);
        CyclicBarrier bar = new CyclicBarrier(3, () -> System.out.println("barrier")); ts.clear(); for (int i = 0; i < 3; i++) ts.add(go(bar::await)); for (Thread t : ts) t.join(); Semaphore sem = new Semaphore(2); sem.acquire(2); System.out.println(sem.tryAcquire() + " " + sem.availablePermits());
        BlockingQueue<Integer> q = new ArrayBlockingQueue<>(3); Thread prod = go(() -> { for (int i = 0; i < 50; i++) q.put(i); q.put(-1); }); int got = 0, x; while ((x = q.take()) >= 0) got += x; System.out.println(got); SynchronousQueue<String> sq = new SynchronousQueue<>(); go(() -> sq.put("hand")); System.out.println(sq.take()); Exchanger<String> ex = new Exchanger<>(); go(() -> ex.exchange("one")); System.out.println(ex.exchange("two")); System.out.println(q.poll(1, TimeUnit.MILLISECONDS)); DelayQueue<Delayed> dq = new DelayQueue<>(); System.out.println(dq.poll());
        ThreadLocal<Integer> tl = ThreadLocal.withInitial(() -> 5); tl.set(6); int[] seen = new int[1]; go(() -> seen[0] = tl.get()).join(); System.out.println(tl.get() + " " + seen[0]); InheritableThreadLocal<String> itl = new InheritableThreadLocal<>(); itl.set("p"); go(() -> System.out.println(itl.get())).join();
        Phaser ph = new Phaser(1); System.out.println(ph.arrive() + " " + ph.getPhase()); Thread d = new Thread(() -> { }, "named"); d.setDaemon(true); d.setPriority(7); System.out.println(d.getName() + d.isDaemon() + d.getPriority() + d.getState() + d.getThreadGroup().getName()); d.start(); d.join(); try { d.start(); } catch (IllegalThreadStateException e) { System.out.println("twice"); }
        CopyOnWriteArrayList<Integer> cow = new CopyOnWriteArrayList<>(List.of(1, 2, 3)); for (Integer i : cow) cow.add(i + 10); System.out.println(cow); ConcurrentSkipListMap<Integer, String> sk = new ConcurrentSkipListMap<>(); for (int i = 0; i < 50; i++) sk.put(i * 7 % 50, "" + i); System.out.println(sk.firstKey() + sk.ceilingEntry(10).toString() + sk.headMap(5)); ConcurrentLinkedDeque<Integer> cl = new ConcurrentLinkedDeque<>(List.of(1, 2)); cl.addFirst(0); System.out.println(cl);
        Timer timer = new Timer(true); CountDownLatch tick = new CountDownLatch(1); timer.schedule(new TimerTask() { public void run() { tick.countDown(); } }, 2); System.out.println(tick.await(5, TimeUnit.SECONDS));
        ThreadPoolExecutor tp = new ThreadPoolExecutor(1, 1, 0, TimeUnit.SECONDS, new ArrayBlockingQueue<>(1), new ThreadPoolExecutor.AbortPolicy()); CountDownLatch hold = new CountDownLatch(1); tp.execute(() -> { try { hold.await(); } catch (InterruptedException e) { } }); tp.execute(() -> { }); try { tp.execute(() -> { }); } catch (RejectedExecutionException e) { System.out.println("rejected"); } hold.countDown(); tp.shutdown(); System.out.println(tp.awaitTermination(5, TimeUnit.SECONDS) + " " + tp.getCompletedTaskCount());
    }
    static int[] counts = new int[1];
    static class Fib extends RecursiveTask<Integer> { final int n; Fib(int n) { this.n = n; } protected Integer compute() { if (n < 2) return n; Fib f = new Fib(n - 1); f.fork(); return new Fib(n - 2).compute() + f.join(); } }
}
