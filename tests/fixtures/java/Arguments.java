import java.util.Arrays;

/** Arguments of a call that nobody else holds, while the class of the called method starts and collects garbage. */
public class Arguments {
    static Object last;

    static int[] fresh(int x) {
        return new int[] {x, x + 1, x + 2};
    }

    /** Takes memory that became free before it looks at the array. */
    static int sum(int[] a) {
        for (int i = 0; i < 5000; i++) last = new int[] {-1, -1, -1};
        return a[0] + a[1] + a[2];
    }

    static class C0 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call0(int x) { return C0.use(fresh(x)); }
    static class C1 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call1(int x) { return C1.use(fresh(x)); }
    static class C2 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call2(int x) { return C2.use(fresh(x)); }
    static class C3 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call3(int x) { return C3.use(fresh(x)); }
    static class C4 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call4(int x) { return C4.use(fresh(x)); }
    static class C5 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call5(int x) { return C5.use(fresh(x)); }
    static class C6 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call6(int x) { return C6.use(fresh(x)); }
    static class C7 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call7(int x) { return C7.use(fresh(x)); }
    static class C8 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call8(int x) { return C8.use(fresh(x)); }
    static class C9 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call9(int x) { return C9.use(fresh(x)); }
    static class C10 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call10(int x) { return C10.use(fresh(x)); }
    static class C11 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call11(int x) { return C11.use(fresh(x)); }
    static class C12 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call12(int x) { return C12.use(fresh(x)); }
    static class C13 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call13(int x) { return C13.use(fresh(x)); }
    static class C14 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call14(int x) { return C14.use(fresh(x)); }
    static class C15 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call15(int x) { return C15.use(fresh(x)); }

    public static void main(String[] args) {
        System.out.println(Arrays.toString(new int[] {call0(0), call1(10), call2(20), call3(30), call4(40), call5(50), call6(60), call7(70), call8(80), call9(90), call10(100), call11(110), call12(120), call13(130), call14(140), call15(150)}));
    }
}
