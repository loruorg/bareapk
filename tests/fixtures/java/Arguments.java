import java.util.Arrays;

/** Arguments of a call that nobody else holds, while the class of the called method starts and collects garbage. */
public class Arguments {
    static Object last;

    static int[] fresh(int x) {
        return new int[] {x, x + 1, x + 2};
    }

    /** Works deep in the stack, so that no old copy of a reference stays there. */
    static int other(int n) {
        if (n == 0) return String.valueOf(n).concat("a").repeat(3).hashCode() & 1;
        long a = n, b = a * 3, c = b * 5, d = c * 7, e = d * 11, f = e * 13;
        return other(n - 1) + (int) (a + b + c + d + e + f & 1);
    }

    /** Takes memory that became free before it looks at the array. */
    static int sum(int[] a) {
        for (int i = 0; i < 100_000; i++) last = new int[] {-1, -1, -1};
        return a[0] + a[1] + a[2];
    }

    static class C0 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call0(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C0.use(a); }
    static class C1 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call1(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C1.use(a); }
    static class C2 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call2(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C2.use(a); }
    static class C3 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call3(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C3.use(a); }
    static class C4 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call4(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C4.use(a); }
    static class C5 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call5(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C5.use(a); }
    static class C6 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call6(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C6.use(a); }
    static class C7 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call7(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C7.use(a); }
    static class C8 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call8(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C8.use(a); }
    static class C9 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call9(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C9.use(a); }
    static class C10 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call10(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C10.use(a); }
    static class C11 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call11(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C11.use(a); }
    static class C12 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call12(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C12.use(a); }
    static class C13 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call13(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C13.use(a); }
    static class C14 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call14(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C14.use(a); }
    static class C15 { static { Runtime.getRuntime().gc(); } static int use(int[] a) { return sum(a); } }
    static int call15(int x) { int[] a = fresh(x); return other(60) < 0 ? 0 : C15.use(a); }

    public static void main(String[] args) {
        System.out.println(Arrays.toString(new int[] {call0(0), call1(10), call2(20), call3(30), call4(40), call5(50), call6(60), call7(70), call8(80), call9(90), call10(100), call11(110), call12(120), call13(130), call14(140), call15(150)}));
    }
}
