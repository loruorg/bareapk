/** Old objects get an old and a new reference in a row, while the collector looks for them beside the program. */
public class Notes {
    static final class Box {
        final int n;

        Box(int n) {
            this.n = n;
        }
    }

    static final class Pair {
        Box first;
        int between;
        Box second;
    }

    /** Keeps the pairs apart, so that a note is about one of them. */
    static byte[] apart;

    static int fill(Pair[] all, Box[] old, int[] table, int round) {
        int sum = 0;
        for (int i = 0; i < all.length; i++) {
            // The search for noted objects also takes the one in front, so neighbours do not follow each other.
            Pair p = all[i * 7919 % all.length];
            Box first = old[i + round & old.length - 1], second = new Box(i - round);
            p.first = first;
            // Slow work without a call or a loop, so that the program does not stop for the collector between the references. The
            // table is larger than the caches, and each look at it could end the method.
            int x = i ^ round;
            x = table[table[table[table[x]]]];
            x = table[table[table[table[x]]]];
            x = table[table[table[table[x]]]];
            x = table[table[table[table[x]]]];
            x = table[table[table[table[x]]]];
            x = table[table[table[table[x]]]];
            x = table[table[table[table[x]]]];
            x = table[table[table[table[x]]]];
            p.between = x;
            p.second = second;
            sum += x;
        }
        return sum;
    }

    public static void main(String[] args) {
        Pair[] all = new Pair[20_000];
        for (int i = 0; i < all.length; i++) {
            all[i] = new Pair();
            apart = new byte[480];
        }
        Box[] old = new Box[1024];
        for (int i = 0; i < old.length; i++) {
            old[i] = new Box(i);
        }
        int[] table = new int[1 << 22];
        for (int i = 0; i < table.length; i++) {
            table[i] = i * 1_664_525 + 1_013_904_223 & table.length - 1;
        }
        int sum = 0, wrong = 0;
        // The collector needs time to come to the wrong moment, and how many rounds that takes depends on the computer.
        long end = System.nanoTime() + 1_000_000_000L;
        for (int round = 0; round < 10 || System.nanoTime() < end; round++) {
            sum += fill(all, old, table, round);
            for (int i = 0; i < all.length; i++) {
                Pair p = all[i * 7919 % all.length];
                sum -= p.between;
                if (p.first.n != (i + round & 1023) || p.second.n != i - round) {
                    wrong++;
                }
            }
        }
        System.out.println(all.length + " pairs, " + wrong + " wrong, " + sum);
    }
}
