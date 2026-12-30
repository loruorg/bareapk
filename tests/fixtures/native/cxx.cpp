// C++: exceptions through many frames, destructors, type information, templates of the library, threads.
#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <functional>
#include <future>
#include <iostream>
#include <map>
#include <memory>
#include <mutex>
#include <regex>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

static std::string log_text;

struct Noisy {
    std::string name;
    explicit Noisy(std::string n) : name(std::move(n)) { log_text += "+" + name; }
    ~Noisy() { log_text += "-" + name; }
};

struct Base {
    virtual ~Base() = default;
    virtual int value() const { return 1; }
};
struct Derived : Base {
    int value() const override { return 2; }
};
struct Other : virtual Base {
    int x = 3;
    int value() const override { return x; }
};

struct Special : std::runtime_error {
    int code;
    Special(int c) : std::runtime_error("special " + std::to_string(c)), code(c) {}
};

__attribute__((noinline)) static int thrower(int depth) {
    Noisy n("d" + std::to_string(depth));
    if (depth == 0) throw Special(42);
    return thrower(depth - 1) + 1;
}

struct Global {
    std::vector<int> v{1, 2, 3};
    ~Global() { std::cout << "global gone " << v.size() << std::endl; }
} global;

static thread_local std::unique_ptr<int> per_thread;

int main() {
    try {
        thrower(4);
    } catch (const Special &e) {
        std::cout << e.what() << " " << e.code << " " << log_text << "\n";
    }
    log_text.clear();
    try {
        try {
            std::vector<int>(3).at(10);
        } catch (const std::exception &e) {
            Noisy n("inner");
            throw;
        }
    } catch (const std::out_of_range &e) {
        std::cout << "out of range " << log_text << "\n";
    }
    int caught = 0;
    for (int i = 0; i < 500; i++) {
        try {
            if (i % 3 == 0) throw i;
            if (i % 3 == 1) throw std::string("s");
            throw 1.5;
        } catch (int) { caught += 1; } catch (const std::string &) { caught += 1000; } catch (...) { caught += 1000000; }
    }
    std::cout << caught << "\n";
    try {
        std::rethrow_exception(std::make_exception_ptr(Special(7)));
    } catch (std::runtime_error &e) { std::cout << e.what() << "\n"; }

    std::unique_ptr<Base> b = std::make_unique<Derived>(), o = std::make_unique<Other>();
    std::cout << b->value() << o->value() << (dynamic_cast<Derived *>(b.get()) != nullptr) << (dynamic_cast<Other *>(b.get()) == nullptr) << "\n";
    try {
        (void)dynamic_cast<Other &>(*b);
    } catch (const std::bad_cast &) { std::cout << "bad cast\n"; }

    std::map<std::string, int> words;
    std::istringstream text("a rose is a rose is a rose and a thorn is a thorn");
    for (std::string w; text >> w;) words[w]++;
    for (auto &[w, n] : words) std::cout << w << n << " ";
    std::cout << "\n";
    std::unordered_map<int, int> squares;
    for (int i = 0; i < 1000; i++) squares[i * 7919 % 10007] = i;
    long sum = 0;
    for (auto &[k, v] : squares) sum += (long)k * v;
    std::vector<int> v(1000);
    for (int i = 0; i < 1000; i++) v[i] = i * 7919 % 1009;
    std::stable_sort(v.begin(), v.end(), std::greater<>());
    std::cout << sum << " " << v[0] << " " << v[999] << " " << std::is_sorted(v.rbegin(), v.rend()) << "\n";
    std::smatch m;
    std::string date = "on 2024-03-15 at";
    if (std::regex_search(date, m, std::regex(R"((\d+)-(\d+)-(\d+))"))) std::cout << m[1] << "/" << m[2] << "/" << m[3] << "\n";
    std::ostringstream f;
    f.precision(10);
    f << 1.0 / 3 << " " << std::hex << 255 << " " << std::boolalpha << true;
    std::cout << f.str() << "\n";

    std::atomic<int> hits{0};
    std::vector<std::thread> pool;
    for (int i = 0; i < 6; i++)
        pool.emplace_back([&, i] {
            per_thread = std::make_unique<int>(i);
            for (int k = 0; k < 100; k++) {
                try {
                    if ((k + i) % 2) throw Special(k);
                } catch (const Special &) { hits++; }
            }
            if (*per_thread != i) hits = -1000;
        });
    for (auto &t : pool) t.join();
    std::cout << hits << "\n";
    auto later = std::async(std::launch::async, [] { std::this_thread::sleep_for(std::chrono::milliseconds(2)); return 99; });
    std::cout << later.get() << "\n";
    auto failed = std::async(std::launch::async, []() -> int { throw Special(5); });
    try {
        failed.get();
    } catch (const Special &e) { std::cout << "from the thread: " << e.code << "\n"; }
    std::mutex mutex;
    std::condition_variable cv;
    bool ready = false;
    std::thread waker([&] { std::lock_guard<std::mutex> g(mutex); ready = true; cv.notify_one(); });
    {
        std::unique_lock<std::mutex> g(mutex);
        cv.wait(g, [&] { return ready; });
    }
    waker.join();
    std::cout << "end" << std::endl;
}
