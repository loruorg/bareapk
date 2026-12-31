import java.util.ArrayList;
import java.util.List;

/** Calls that give the same values in another order, as programs that copy in both directions do. */
public class Swaps {
    enum Job { WRITE, READ, DELETE, MOVE, NOTHING }

    interface Place {
        boolean isLocal();

        String file(String name);

        boolean write(String from, Item item);
    }

    static final class Folder implements Place {
        private final String path;

        Folder(String path) {
            this.path = path;
        }

        @Override
        public boolean isLocal() {
            return true;
        }

        @Override
        public String file(String name) {
            return join(path, name);
        }

        @Override
        public boolean write(String from, Item item) {
            System.out.println(from + " to " + join(join(path, item.folder), item.name));
            return true;
        }
    }

    static final class Item {
        String folder = "";
        String name;

        Item(String name) {
            this.name = name;
        }
    }

    static final class Side {
        Job job = Job.NOTHING;
        Item item;
        boolean isDeleted;
    }

    static final class Pair {
        final Side a = new Side();
        final Side b = new Side();
    }

    static String join(String folder, String name) {
        if (name.isEmpty()) {
            return folder;
        }
        return folder.endsWith("/") || folder.isEmpty() ? folder + name : folder + "/" + name;
    }

    static Pair pair(Job a, Job b, String name) {
        Pair pair = new Pair();
        pair.a.job = a;
        pair.b.job = b;
        pair.a.item = new Item(name);
        pair.b.item = new Item(name);
        return pair;
    }

    private boolean copy(Side from, Side to, Place source, Place target) {
        boolean isLocal = source.isLocal();
        boolean isNear = target.isLocal();
        String name = join(from.item.folder, from.item.name);
        String other = join(to.item.folder, to.item.name);
        if (isLocal) {
            String file = source.file(name);
            if (file != null) {
                return target.write(file, to.item);
            }
            isLocal = false;
        }
        if (isNear) {
            System.out.println("near " + target.file(other));
        }
        return isLocal;
    }

    private int apply(List<Pair> all, Place a, Place b) {
        int done = 0;
        int failed = 0;
        for (Pair pair : all) {
            boolean isGood;
            switch (pair.a.job) {
                case READ:
                    if (pair.b.job != Job.WRITE) {
                        failed++;
                        continue;
                    }
                    isGood = copy(pair.a, pair.b, a, b);
                    if (pair.a.isDeleted) {
                        System.out.println("delete " + a.file(pair.a.item.name));
                    }
                    break;
                case WRITE:
                    if (pair.b.job != Job.READ) {
                        failed++;
                        continue;
                    }
                    isGood = copy(pair.b, pair.a, b, a);
                    if (pair.b.isDeleted) {
                        System.out.println("delete " + b.file(pair.b.item.name));
                    }
                    break;
                default:
                    isGood = false;
            }
            if (isGood) {
                done++;
            } else {
                failed++;
            }
        }
        return done * 1000 + failed;
    }

    private static int digits(int a, int b, int c, int d) {
        return a * 1000 + b * 100 + c * 10 + d;
    }

    /** All orders of four values, two of which are arguments of the caller at the same places. */
    private static long orders(int a, int b, int c, int d) {
        long sum = digits(a, b, c, d);
        sum = sum * 31 + digits(b, a, c, d);
        sum = sum * 31 + digits(a, b, d, c);
        sum = sum * 31 + digits(b, a, d, c);
        sum = sum * 31 + digits(d, c, b, a);
        sum = sum * 31 + digits(b, c, d, a);
        sum = sum * 31 + digits(d, a, b, c);
        return sum * 31 + digits(c, d, a, b);
    }

    public static void main(String[] arguments) {
        Swaps swaps = new Swaps();
        Place first = new Folder("/first");
        Place second = new Folder("/second/");
        List<Pair> all = new ArrayList<>();
        all.add(pair(Job.READ, Job.WRITE, "own"));
        all.add(pair(Job.WRITE, Job.READ, "notes"));
        all.add(pair(Job.READ, Job.WRITE, "more"));
        all.add(pair(Job.WRITE, Job.DELETE, "wrong"));
        for (int i = 0; i < 3; i++) {
            System.out.println(swaps.apply(all, first, second));
            System.out.println(swaps.apply(all, second, first));
        }
        long sum = 0;
        for (int i = 0; i < 20000; i++) {
            sum = sum * 7 + orders(i & 7, i >> 3 & 7, i >> 6 & 7, i >> 9 & 7);
        }
        System.out.println(orders(1, 2, 3, 4) + " " + sum);
    }
}
