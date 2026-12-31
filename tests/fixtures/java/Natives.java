import java.util.regex.*;

/** Objects with memory outside of the heap that live for a while. A collection that looks only at new objects does not see their end. */
public class Natives {
    public static void main(String[] args) {
        Pattern digits = Pattern.compile("([0-9]+)x");
        Matcher[] kept = new Matcher[10_000];
        int found = 0;
        for (int i = 0; i < 400_000; i++) {
            Matcher last = kept[i % kept.length];
            if (last != null && last.find()) found++;
            kept[i % kept.length] = digits.matcher("17x");
        }
        System.out.println(found);
    }
}
