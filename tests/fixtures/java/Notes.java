/** Old objects get two new references in a row, while the collector looks for them beside the program. */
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

    static int fill(Pair[] all, int round) {
        int sum = 0;
        for (int i = 0; i < all.length; i++) {
            Pair p = all[i];
            Box first = new Box(i + round), second = new Box(i - round);
            p.first = first;
            // Work without a call or a loop, so that the program does not stop for the collector between the references.
            int x = i ^ round;
            x = x * 31 + (x >>> 7);
            x = x * 37 + (x >>> 5);
            x = x * 41 + (x >>> 9);
            x = x * 43 + (x >>> 3);
            x = x * 47 + (x >>> 11);
            x = x * 53 + (x >>> 6);
            x = x * 59 + (x >>> 8);
            x = x * 61 + (x >>> 4);
            x = x * 67 + (x >>> 7);
            x = x * 71 + (x >>> 5);
            x = x * 73 + (x >>> 9);
            x = x * 79 + (x >>> 3);
            x = x * 83 + (x >>> 11);
            x = x * 89 + (x >>> 6);
            x = x * 97 + (x >>> 8);
            x = x * 101 + (x >>> 4);
            p.between = x;
            p.second = second;
            sum += x;
        }
        return sum;
    }

    public static void main(String[] args) {
        Pair[] all = new Pair[3000];
        for (int i = 0; i < all.length; i++) {
            all[i] = new Pair();
            apart = new byte[600];
        }
        int sum = 0, wrong = 0;
        for (int round = 0; round < 600; round++) {
            sum += fill(all, round);
            for (int i = 0; i < all.length; i++) {
                sum -= all[i].between;
                if (all[i].first.n != i + round || all[i].second.n != i - round) {
                    wrong++;
                }
            }
        }
        System.out.println(all.length + " pairs, " + wrong + " wrong, " + sum);
    }
}
