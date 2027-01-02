//! What an embedder can do with a page, and what a page tells its embedder. It is the same for every engine.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use bareapk_gfx::bitmap::Bitmap;
use bareapk_gfx::canvas::DisplayList;

/// Name and value of each header, in order.
pub type Headers = Vec<(String, String)>;

/// Takes one answer, on any thread.
pub type Reply<T> = Box<dyn FnOnce(T) + Send>;

/// What a page shall show.
#[derive(Clone, Debug, PartialEq)]
pub enum Load {
    /// An address, with headers for the first request.
    Url { url: String, headers: Headers },
    /// A form that is sent.
    Post { url: String, body: Vec<u8> },
    /// A document from memory, as if it came from `base`. `history` is its address in the history.
    Data { body: Vec<u8>, mime: String, base: Option<String>, history: Option<String> },
}

/// A request of a page for a document or a part of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: Headers,
    pub is_main_frame: bool,
    pub is_redirect: bool,
    /// A person caused it by a touch or a key.
    pub has_gesture: bool,
    /// It is for a document of a frame, not for a part of one.
    pub is_document: bool,
}

/// An answer to a request that does not come from the network.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub headers: Headers,
    /// Type of the content, without the encoding.
    pub mime: Option<String>,
    pub encoding: Option<String>,
    pub body: Vec<u8>,
}

/// Why something could not be loaded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoadError {
    #[default]
    Unknown,
    NameNotResolved,
    /// The device has no network.
    Offline,
    Connect,
    Io,
    Timeout,
    TooManyRedirects,
    UnsupportedScheme,
    Certificate,
    BadUrl,
    FileNotFound,
    Blocked,
    /// The app may not use connections that others can read.
    Cleartext,
    /// The embedder or the page itself stopped it. Nobody is told.
    Aborted,
}

/// Who loads what a request asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    /// The engine, from the network.
    Continue,
    Respond(Response),
    Fail(LoadError),
}

/// One place in the history of a page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub url: String,
    pub original_url: String,
    pub title: String,
}

/// Something that happened in a page. Events come in the order in which a phone reports them.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A new document replaced the old one.
    Started {
        url: String,
    },
    /// The document changed its address, with or without a new document.
    Visited {
        url: String,
        is_reload: bool,
    },
    /// The new document is on the screen, and the old one is gone.
    Visible {
        url: String,
    },
    Finished {
        url: String,
    },
    /// 0 to 100.
    Progress(u8),
    Title(String),
    /// The picture file of the icon that the page names.
    Icon(Vec<u8>),
    TouchIcon {
        url: String,
        is_precomposed: bool,
    },
    History {
        entries: Vec<Entry>,
        current: usize,
    },
    /// The engine loads something that the embedder did not answer itself.
    Resource {
        url: String,
    },
    Error {
        request: Request,
        error: LoadError,
        text: String,
    },
    HttpError {
        request: Request,
        response: Response,
    },
    Console {
        level: ConsoleLevel,
        text: String,
        source: String,
        line: u32,
    },
    /// Where the visible part begins, in pixels.
    Scrolled {
        x: i32,
        y: i32,
    },
    /// Size of the whole document, in pixels.
    ContentSize {
        width: i32,
        height: i32,
    },
    /// Pixels of the screen for each pixel of the page.
    Scale(f32),
    /// The smallest and the largest [`Scale`](Self::Scale) that the page allows.
    ZoomRange(f32, f32),
    Download {
        url: String,
        disposition: String,
        mime: String,
        length: i64,
    },
    /// `current` counts from 0.
    Found {
        current: u32,
        count: u32,
        is_done: bool,
    },
    /// An element fills the screen, or does not any more.
    Fullscreen(bool),
    /// The field for text that has the focus, or none.
    Editing(Option<Editing>),
    /// Words that a person has selected outside of a field, or none.
    Selected(Option<Selected>),
    /// The page has had the key with this number. Nobody did anything with it if it is not used.
    KeyDone {
        id: u64,
        is_used: bool,
    },
    /// A server offers to log in with an account of the device.
    LoginOffer {
        realm: String,
        account: Option<String>,
        arguments: String,
    },
    /// The certificate of the server of the document, as DER. None for documents without one.
    Certificate(Option<Vec<u8>>),
    /// The page closed itself with `window.close()`.
    Closed,
    /// The process of the page ended.
    Gone {
        crashed: bool,
    },
    /// The page needs a browser, and this computer has none.
    NeedsBrowser {
        /// What the page has that needs one.
        why: String,
    },
    /// Something about the engine that a developer should know.
    Note(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleLevel {
    Tip,
    Log,
    Warning,
    Error,
    Debug,
}

/// Selected words of a page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selected {
    pub text: String,
    /// Left, top, right, bottom in pixels from the corner of the view.
    pub bounds: [i32; 4],
}

/// A field for text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Editing {
    pub text: String,
    /// In UTF-16 units.
    pub selection: (usize, usize),
    pub composition: Option<(usize, usize)>,
    /// `type` of the element, or its `inputmode`.
    pub kind: String,
    pub is_multiline: bool,
    pub is_password: bool,
    pub action: String,
}

/// A dialog that a script opens. The script waits for the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
    BeforeUnload,
}

/// A question to the embedder.
pub enum Question {
    /// A dialog. The answer is None for "no", or the text of a prompt.
    Dialog { kind: DialogKind, url: String, text: String, default: String, reply: Reply<Option<String>> },
    /// Files for an `<input type=file>`. None changes nothing.
    Files { accept: Vec<String>, is_multiple: bool, is_folder: bool, reply: Reply<Option<Vec<PathBuf>>> },
    /// Name and password for a server.
    Login { host: String, realm: String, is_first: bool, reply: Reply<Option<(String, String)>> },
    /// A certificate that cannot be trusted. True goes on.
    Certificate { url: String, problem: CertificateProblem, der: Vec<u8>, reply: Reply<bool> },
    /// Things that a page may only do when somebody allows it. The answer has those that are allowed.
    Permission { origin: String, wants: Vec<Capability>, reply: Reply<Vec<Capability>> },
    /// The position of the device.
    Position { origin: String, reply: Reply<Located> },
    /// A new window. The answer is the page that takes its place, or none.
    Window { url: String, is_dialog: bool, has_gesture: bool, reply: Reply<Option<Arc<dyn Page>>> },
    /// A form would be sent a second time.
    Resubmit { reply: Reply<bool> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertificateProblem {
    NotYetValid,
    Expired,
    WrongName,
    Untrusted,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Camera,
    Microphone,
    ProtectedMedia,
    Midi,
}

/// A call from a script to an object of the embedder.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectCall {
    /// Number of the object, as given to [`Page::add_object`] or in an answer.
    pub object: u64,
    pub method: String,
    pub arguments: Vec<ScriptValue>,
    /// Origin of the document that calls.
    pub origin: String,
}

/// A value that goes between a script and the embedder.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ScriptValue {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<ScriptValue>),
    /// Any other object of the script, which the embedder cannot use.
    Other,
    /// An object of the embedder, with the names of its methods.
    Object {
        id: u64,
        methods: Vec<String>,
    },
}

/// The embedder of a page. Its methods are called on threads of the engine and must not wait long, except for
/// [`call`](Self::call).
pub trait Client: Send + Sync {
    /// The picture of the page changed, so it should be drawn again soon.
    fn redraw(&self);

    fn event(&self, event: Event);

    /// Every question gets one answer. A dropped `reply` means "no".
    fn ask(&self, question: Question);

    /// The page wants to go to another address by itself. True means that the embedder took care of it.
    fn takes_over(&self, request: Request, reply: Reply<bool>);

    /// The page needs a document or a part of one.
    fn load(&self, request: Request, reply: Reply<Decision>);

    /// Runs a method of an object of the embedder. The script waits. An error is the text of an exception.
    fn call(&self, call: ObjectCall, reply: Reply<Result<ScriptValue, String>>);

    /// A message for a port of [`Page::open_channel`], or for a listener of [`Page::listen`].
    fn message(&self, port: u64, message: Message);
}

/// A message between a script and the embedder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub text: Option<String>,
    pub bytes: Option<Vec<u8>>,
    /// Ports that travel with the message.
    pub ports: Vec<u64>,
    pub origin: String,
    pub is_main_frame: bool,
    /// Port for an answer to a message that came to a listener of [`Page::listen`], or 0.
    pub answer: u64,
}

/// How an engine treats a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub runs_scripts: bool,
    /// None for the one of the engine.
    pub user_agent: Option<String>,
    /// Percent.
    pub text_zoom: u32,
    /// Pages are laid out in the width that they name, or in 980 pixels, in place of the width of the view.
    pub wide_viewport: bool,
    /// Pages that are too wide start so small that they fit.
    pub overview: bool,
    /// Percent of the first scale. 0 lets the page decide.
    pub initial_scale: u32,
    pub can_zoom: bool,
    pub loads_images: bool,
    pub blocks_network_images: bool,
    pub blocks_network: bool,
    /// Pages from files may read other files.
    pub file_access_from_files: bool,
    /// Pages from files may read everything.
    pub universal_access_from_files: bool,
    pub has_storage: bool,
    pub opens_windows: bool,
    pub can_have_windows: bool,
    pub needs_gesture_for_media: bool,
    pub allows_mixed_content: bool,
    pub cache: Cache,
    pub encoding: String,
    /// Families for `standard`, `fixed`, `serif`, `sans-serif`, `cursive` and `fantasy`.
    pub fonts: [String; 6],
    pub font_size: u32,
    pub fixed_font_size: u32,
    pub least_font_size: u32,
    pub least_logical_font_size: u32,
    /// The page sees a dark theme.
    pub is_dark: bool,
    /// Pages without a dark theme are made dark.
    pub darkens: bool,
    /// The name for servers when the app has none of its own. Servers that ask get its details, as long as the app has it in
    /// its own name. Without it, `user_agent` is the usual one.
    pub usual_agent: Option<String>,
    /// Language tags with commas, best first.
    pub languages: String,
    pub phone: Phone,
    pub is_online: bool,
    pub is_muted: bool,
    pub third_party_cookies: bool,
    /// Colour behind the page as `0xAARRGGBB`.
    pub background: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            runs_scripts: false,
            user_agent: None,
            text_zoom: 100,
            wide_viewport: false,
            overview: false,
            initial_scale: 0,
            can_zoom: true,
            loads_images: true,
            blocks_network_images: false,
            blocks_network: false,
            file_access_from_files: false,
            universal_access_from_files: false,
            has_storage: false,
            opens_windows: false,
            can_have_windows: false,
            needs_gesture_for_media: true,
            allows_mixed_content: false,
            cache: Cache::Default,
            encoding: "UTF-8".into(),
            fonts: ["sans-serif", "monospace", "serif", "sans-serif", "cursive", "fantasy"].map(Into::into),
            font_size: 16,
            fixed_font_size: 13,
            least_font_size: 8,
            least_logical_font_size: 8,
            is_dark: false,
            darkens: false,
            usual_agent: None,
            languages: "en-US".into(),
            phone: Phone::default(),
            is_online: true,
            is_muted: false,
            third_party_cookies: false,
            background: 0xffff_ffff,
        }
    }
}

/// What a page can find out about the phone beside its screen and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phone {
    /// System and processor, as `uname` has them.
    pub platform: String,
    /// All memory, in bytes.
    pub memory: u64,
    pub battery_percent: u8,
    pub is_charging: bool,
    pub network: Network,
    /// Milliseconds that its clock is ahead of that of the computer.
    pub clock_offset: i64,
    /// How many processors it has. Without a number, pages see those of the computer.
    pub processors: Option<u32>,
    /// Without it, pages see the graphics of the computer.
    pub graphics: Option<Graphics>,
}

impl Default for Phone {
    fn default() -> Self {
        Self {
            platform: "Linux aarch64".into(),
            memory: 4 << 30,
            battery_percent: 100,
            is_charging: true,
            network: Network::default(),
            clock_offset: 0,
            processors: None,
            graphics: None,
        }
    }
}

/// What the phone is connected to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Network {
    #[default]
    Wifi,
    Ethernet,
    /// 2, 3, 4 or 5.
    Mobile {
        generation: u8,
    },
}

/// What OpenGL says on this phone. WebGL says the same.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graphics {
    pub vendor: String,
    pub renderer: String,
    /// `GL_EXTENSIONS`. Empty when nobody has named them.
    pub extensions: Vec<String>,
    /// Numbers by their name, such as `GL_MAX_TEXTURE_SIZE`.
    pub limits: BTreeMap<String, i64>,
}

/// What the sensors of the phone say, in the directions of the phone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    /// Meters per second squared, with the pull of the earth.
    pub acceleration: [f32; 3],
    /// The same without what comes from a movement.
    pub gravity: [f32; 3],
    /// Radians per second around each direction.
    pub turning: [f32; 3],
}

/// The phone lies on a table.
impl Default for Motion {
    fn default() -> Self {
        let pull = [0.0, 0.0, 9.80665];
        Self { acceleration: pull, gravity: pull, turning: [0.0; 3] }
    }
}

/// The answer to a page that asks where the phone is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Located {
    /// Somebody has refused it.
    Refused,
    /// The page may know it, but the phone does not know it itself.
    Unknown,
    At(Location),
}

/// Where the phone is, in degrees and meters.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Location {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    /// Degrees from north.
    pub heading: Option<f64>,
    /// Meters per second.
    pub speed: Option<f64>,
}

/// Whether stored copies are used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cache {
    #[default]
    Default,
    /// Also old ones.
    ElseNetwork,
    Never,
    Only,
}

/// The place of a page on the screen, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    /// Pixels of the screen for each pixel of a page at scale 1.
    pub density: f32,
    /// The whole screen. Without it, it is as large as the page and upright.
    pub screen: Option<Screen>,
}

/// A screen in pixels, as somebody holds it now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    /// Quarters of a turn from its usual position, as `Surface.ROTATION_*` counts them.
    pub turn: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchAction {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Finger {
    pub id: i32,
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
}

/// Bits of [`Key::modifiers`].
pub mod modifier {
    pub const ALT: u8 = 1;
    pub const CONTROL: u8 = 2;
    pub const META: u8 = 4;
    pub const SHIFT: u8 = 8;
}

/// A key as the DOM names it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Key {
    /// Number for [`Event::KeyDone`], or 0 if nobody wants to know.
    pub id: u64,
    pub is_down: bool,
    pub is_repeat: bool,
    /// `KeyboardEvent.key`.
    pub key: String,
    /// `KeyboardEvent.code`.
    pub code: String,
    /// `KeyboardEvent.keyCode`.
    pub number: u32,
    /// What the key writes, if anything.
    pub text: String,
    pub modifiers: u8,
}

/// Something that a person does with a page. Places are pixels from the corner of the view.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// All fingers that are on the page. For `Up` those that stay.
    Touch {
        action: TouchAction,
        fingers: Vec<Finger>,
    },
    /// Distances in pixels, positive to the right and down.
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    Hover {
        x: f32,
        y: f32,
    },
    Key(Key),
    /// Writes a text at the cursor, in place of what is selected or being composed.
    Text(String),
    /// Text that an input method still changes, with the cursor in it.
    Compose {
        text: String,
        cursor: usize,
    },
    /// Accepts what is being composed.
    FinishComposing,
    /// Deletes units around the cursor.
    Delete {
        before: usize,
        after: usize,
    },
    Select {
        start: usize,
        end: usize,
    },
    /// The action key of a keyboard on the screen.
    EditorAction,
}

/// A part of the page as assistive technology sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    /// Number in the page, above 0.
    pub id: i32,
    pub role: Role,
    pub text: String,
    pub hint: String,
    /// Value of the attribute `id`.
    pub name: String,
    /// Address of a link.
    pub url: String,
    /// Left, top, right, bottom in pixels from the corner of the view.
    pub bounds: [i32; 4],
    pub is_clickable: bool,
    pub is_focusable: bool,
    pub is_focused: bool,
    pub is_disabled: bool,
    /// None for something that cannot be checked.
    pub checked: Option<bool>,
    pub is_selected: bool,
    pub is_scrollable: bool,
    pub is_editable: bool,
    pub is_password: bool,
    /// 1 to 6 for headings.
    pub level: u8,
    pub children: Vec<Node>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Group,
    Text,
    Heading,
    Link,
    Button,
    Field,
    CheckBox,
    RadioButton,
    Switch,
    Slider,
    Choice,
    Option,
    Picture,
    List,
    ListItem,
    Table,
    Row,
    Cell,
    Progress,
    Dialog,
    Frame,
    Media,
}

/// Something that is done with a [`Node`].
#[derive(Clone, Debug, PartialEq)]
pub enum NodeAction {
    Click,
    LongClick,
    Focus,
    ClearFocus,
    ScrollForward,
    ScrollBackward,
    ScrollIntoView,
    SetText(String),
    SetSelection(usize, usize),
}

/// What is under a finger.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hit {
    pub link: Option<String>,
    pub link_text: String,
    pub picture: Option<String>,
    pub is_editable: bool,
}

/// What a page looks like now.
#[derive(Clone)]
pub enum Picture {
    /// Nothing yet.
    None,
    /// Pixels of the visible part. The offsets tell which part of the document they show.
    Pixels { bitmap: Bitmap, x: i32, y: i32 },
    /// The whole document, in pixels of the screen at scale 1.
    Drawing { list: Arc<DisplayList>, background: u32 },
}

/// Which engine shows a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineKind {
    Browser,
    Small,
}

/// A window that a page has opened and that no page object has yet.
pub struct Window(pub(crate) crate::browser::Opened);

/// How a page is seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sight {
    /// Somebody can see it.
    #[default]
    Seen,
    /// No view shows it, but it goes on as if one did. Android treats a view so that has left its window.
    Apart,
    /// Its document knows that nobody sees it. Its animations stand still, and its timers are slow.
    Hidden,
}

/// A page in an engine. No method waits. What a page cannot do is reported as a note.
pub trait Page: Send + Sync {
    fn engine(&self) -> EngineKind;

    fn load(&self, load: Load);
    fn reload(&self);
    fn stop(&self);
    /// Goes through the history.
    fn go(&self, steps: i32);
    /// Keeps only the current place of the history.
    fn clear_history(&self, done: Reply<()>);
    /// Puts a history in the place of the present one and loads its current entry.
    fn restore(&self, entries: Vec<Entry>, current: usize);

    fn set_settings(&self, settings: Settings);
    fn set_size(&self, size: Size);
    fn set_sight(&self, sight: Sight);
    fn set_focused(&self, focused: bool);
    /// The phone moves. An engine without scripts has nobody who wants to know.
    fn set_motion(&self, _: Motion) {}
    /// The phone is at another place. A page that may know the place hears of it.
    fn set_location(&self, _: Option<Location>) {}

    fn picture(&self) -> Picture;
    fn input(&self, input: Input);
    /// Shows another part of the document.
    fn scroll_to(&self, x: i32, y: i32);
    /// Multiplies the scale. The place, if any, stays where it is.
    fn zoom_by(&self, factor: f32, around: Option<(f32, f32)>);

    /// Runs a script and gives its result as JSON.
    fn evaluate(&self, script: String, reply: Option<Reply<String>>);
    /// Scripts of all later documents can call this object by its name.
    fn add_object(&self, name: String, id: u64, methods: Vec<String>);
    fn remove_object(&self, name: String);
    /// Runs before every script of later documents from these origins. The number is for [`remove_script`](Self::remove_script).
    fn add_script(&self, id: u64, script: String, origins: Vec<String>);
    fn remove_script(&self, id: u64);
    /// Gives later documents from these origins an object with `postMessage`. Messages come with the number `id`.
    fn listen(&self, id: u64, name: String, origins: Vec<String>);
    fn stop_listening(&self, name: String);

    /// Makes two connected ports with these numbers.
    fn open_channel(&self, first: u64, second: u64);
    fn post_to_port(&self, port: u64, message: Message);
    fn close_port(&self, port: u64);
    /// Sends a message to the window of the main frame. `*` allows every origin.
    fn post_to_window(&self, message: Message, origin: String);

    fn find(&self, text: String);
    fn find_next(&self, forward: bool);
    fn clear_find(&self);

    fn hit(&self, x: f32, y: f32, reply: Reply<Hit>);
    fn has_pictures(&self, reply: Reply<bool>);
    /// The parts of the page that a person can see or use.
    fn tree(&self, reply: Reply<Vec<Node>>);
    fn act(&self, node: i32, action: NodeAction);
    /// Calls back when the present state of the page is in its picture.
    fn when_drawn(&self, reply: Reply<()>);
    /// The page as a file with all its parts.
    fn archive(&self, reply: Reply<Option<Vec<u8>>>);
    /// The page as a PDF file, with this size of its paper in inches.
    fn print(&self, paper: (f32, f32), reply: Reply<Option<Vec<u8>>>);
    /// False when the page uses the present touch itself, as a game does. Then a finger that rests means nothing special.
    fn is_touch_free(&self, reply: Reply<bool>);
    /// Selects the word at this place of the view. The answer is false when there is none.
    fn select_at(&self, x: f32, y: f32, reply: Reply<bool>);
    /// Extends the selection from the word of [`select_at`](Self::select_at) to this place.
    fn select_to(&self, x: f32, y: f32);
    fn select_all(&self);
    fn clear_selection(&self);
    fn exit_fullscreen(&self);
    /// Takes a window that another page has opened.
    fn adopt(&self, window: Window);
    fn clear_cache(&self);

    /// Ends the page. Nothing is reported after this.
    fn close(&self);
}
