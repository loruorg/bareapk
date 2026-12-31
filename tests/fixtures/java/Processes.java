import java.util.function.Function;

/** Runs in two processes at the same time in the test `processes.rs`. As a program it has only itself to ask. */
public class Processes {
    /** Each process has a number of its own here. */
    static int count;
    /** Calls {@link #answer} in the other process. */
    static Function<String, String> other = Processes::answer;

    static void use(Function<String, String> way) {
        other = way;
    }

    /** Asks the other process, which asks this one again, until the text is long enough. */
    static String answer(String text) {
        count++;
        StringBuilder own = new StringBuilder();
        for (int i = 0; i < 100; i++) own.append(text);
        if (own.length() != 100 * text.length()) throw new IllegalStateException("a text is damaged");
        return text.length() < 8 ? "(" + other.apply(text + "+") + ")" : text;
    }

    /** The other process gets no exception as an object, because it has another class for it. */
    static String fail(String text) {
        throw new IllegalArgumentException(text);
    }

    public static void main(String[] args) {
        System.out.println("count " + count + " after " + answer("abc"));
        System.out.println("count " + count);
    }
}
