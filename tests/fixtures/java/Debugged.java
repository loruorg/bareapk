/** A program for the test of the debugger: places to stop at, values of several kinds, calls, a loop and exceptions. */
public class Debugged {
    static int counter = 3;
    final String name;
    long total;

    Debugged(String name) {
        this.name = name;
    }

    @Override public String toString() {
        return "Debugged " + name;
    }

    int add(int a, long b) {
        int sum = a + (int) b;
        total += sum;
        return sum;
    }

    static void fail() {
        throw new IllegalStateException("on purpose");
    }

    public static void main(String[] args) {
        Debugged d = new Debugged("one");
        int all = 0;
        for (int i = 0; i < 3; i++) {
            all += d.add(i, 10L);
        }
        System.out.println(all + " " + d.total + " " + counter);
        try {
            fail();
        } catch (IllegalStateException e) {
            System.out.println(e.getMessage());
        }
    }
}
