package bareapk

// Point is a place on the screen: pixels from the left and from the top.
type Point [2]float64

// Bounds is a rectangle in pixels of the screen.
type Bounds struct {
	Left   int `json:"left"`
	Top    int `json:"top"`
	Right  int `json:"right"`
	Bottom int `json:"bottom"`
}

// View is a view on the screen.
type View struct {
	Class       string `json:"class"`
	ID          string `json:"id"`
	Text        string `json:"text"`
	Hint        string `json:"hint"`
	Description string `json:"description"`
	Bounds      Bounds `json:"bounds"`
	Clickable   bool   `json:"clickable"`
	Focusable   bool   `json:"focusable"`
	Focused     bool   `json:"focused"`
	Enabled     bool   `json:"enabled"`
	Checkable   bool   `json:"checkable"`
	Checked     bool   `json:"checked"`
	Selected    bool   `json:"selected"`
	Scrollable  bool   `json:"scrollable"`
	Editable    bool   `json:"editable"`
	Password    bool   `json:"password"`
	Children    []View `json:"children"`
}

// Info is the state of an app.
type Info struct {
	Package     string `json:"package"`
	Label       string `json:"label"`
	VersionName string `json:"version_name"`
	VersionCode int64  `json:"version_code"`
	Activity    string `json:"activity"`
	Width       int    `json:"width"`
	Height      int    `json:"height"`
	Density     int    `json:"density"`
	Orientation string `json:"orientation"`
	Paused      bool   `json:"paused"`
	ABI         string `json:"abi"`
	APILevel    int    `json:"api_level"`
	// ADB is the address for "adb connect", if the app was started with a port for it.
	ADB string `json:"adb"`
	// StartImage says that the app began with the start image of the platform, which makes its start faster.
	StartImage bool `json:"start_image"`
	// AppImage says that the app got its classes from the image that an earlier start of it left.
	AppImage bool `json:"app_image"`
	// OpenPorts are the servers of the app that others reach now.
	OpenPorts []OpenPort `json:"open_ports"`
	// IsSecure says that the app wants no pictures of what is on its screen now.
	IsSecure bool `json:"is_secure"`
}

// OpenPort is a server of an app. It has another port on the computer when a program had that of the app already.
type OpenPort struct {
	App      int `json:"app"`
	Computer int `json:"computer"`
}

// Stats is what an app uses.
type Stats struct {
	MemoryBytes   uint64 `json:"memory_bytes"`
	ResidentBytes uint64 `json:"resident_bytes"`
	JavaHeapBytes uint64 `json:"java_heap_bytes"`
	CPUMillis     uint64 `json:"cpu_ms"`
	UptimeMillis  uint64 `json:"uptime_ms"`
	Frames        uint64 `json:"frames"`
	JankyFrames   uint64 `json:"janky_frames"`
	Threads       int    `json:"threads"`
	// SoundGaps is how often the sound broke off and went on, because the app or this computer was late.
	SoundGaps uint64 `json:"sound_gaps"`
}

// Notification is a notification of an app.
type Notification struct {
	ID      int    `json:"id"`
	Tag     string `json:"tag"`
	Channel string `json:"channel"`
	Title   string `json:"title"`
	Text    string `json:"text"`
	// Actions are the labels of its buttons.
	Actions []string `json:"actions"`
	// Ongoing says that it stays until the app removes it.
	Ongoing bool `json:"ongoing"`
}

// Shortcut is something that an app offers to open from outside.
type Shortcut struct {
	ID    string `json:"id"`
	Label string `json:"label"`
	// LongLabel is a longer name, for a place with more room.
	LongLabel string `json:"long_label"`
}

// LogLine is a line of the log.
type LogLine struct {
	TimeMillis uint64 `json:"time_ms"`
	Level      string `json:"level"`
	Tag        string `json:"tag"`
	Message    string `json:"message"`
	Thread     int    `json:"thread"`
}

// ShellResult is the exit code and the output of a shell command.
type ShellResult struct {
	Code   int    `json:"code"`
	Output string `json:"output"`
}

// Event is something that happened in an app. Kind says which of the other fields have a value:
// started (Package), first_frame (AfterMillis), activity (Name), log (Level, Tag, Message), toast (Text),
// notifications (Count), shortcuts (Count), open_url (URL), open_ports (Ports), install_app (Number, Files, Package, Label),
// resized (Width, Height), not_responding (Trace) and ended (Reason, with Code or Trace).
type Event struct {
	Kind        string     `json:"event"`
	Package     string     `json:"package"`
	Name        string     `json:"name"`
	AfterMillis uint64     `json:"after_ms"`
	Level       string     `json:"level"`
	Tag         string     `json:"tag"`
	Message     string     `json:"message"`
	Text        string     `json:"text"`
	Count       int        `json:"count"`
	URL         string     `json:"url"`
	Ports       []OpenPort `json:"ports"`
	Number      int        `json:"number"`
	Files       []string   `json:"files"`
	Label       string     `json:"label"`
	Width       int        `json:"width"`
	Height      int        `json:"height"`
	Reason      string     `json:"reason"`
	Code        int        `json:"code"`
	Trace       string     `json:"trace"`
}

// AppPackage is what an APK file is.
type AppPackage struct {
	Package     string `json:"package"`
	Label       string `json:"label"`
	VersionName string `json:"version_name"`
	VersionCode int64  `json:"version_code"`
	MinSDK      int    `json:"min_sdk"`
	TargetSDK   int    `json:"target_sdk"`
	// ABIs are the processors that its machine code is for. It is empty when the app has no machine code.
	ABIs         []string `json:"abis"`
	Permissions  []string `json:"permissions"`
	MainActivity string   `json:"main_activity"`
	// Icon is a PNG file. It is nil without IconSize, and when the resources are not enough to draw it.
	Icon []byte `json:"icon"`
	// Signers are the SHA-256 of each signing certificate. It is empty without a valid signature.
	Signers []string `json:"signers"`
	// Lineage has the certificates that the maker used before, oldest first.
	Lineage []string `json:"lineage"`
	// SignatureError says why the signature is not valid.
	SignatureError string `json:"signature_error"`
}

// PlatformStatus says whether apps can start.
type PlatformStatus struct {
	Installed bool `json:"installed"`
	API       int  `json:"api"`
	// ABIs are the processor types whose libraries are there.
	ABIs []string `json:"abis"`
	// Reason says why a setup is needed: missing, incomplete, outdated or missing_abi.
	Reason string `json:"reason"`
	// Message is the same for people.
	Message string `json:"message"`
	// DownloadSize is what a setup downloads, in bytes. It is nil when Google's list could not be read.
	DownloadSize *int64 `json:"download_size"`
	// Setup is what a setup does now, or how the last one failed.
	Setup *SetupEvent `json:"setup"`
	// Browser shows the web pages of apps. Other apps need none.
	Browser BrowserStatus `json:"browser"`
}

// BrowserStatus says which browser shows the web pages of apps.
type BrowserStatus struct {
	Installed bool `json:"installed"`
	// Own says that a setup got it.
	Own     bool   `json:"own"`
	Version string `json:"version"`
	Path    string `json:"path"`
	// Reason says why there is something to do: missing, outdated or unsupported. A setup cannot help with the last one.
	Reason string `json:"reason"`
	// Message is the same for people.
	Message string `json:"message"`
	// DownloadSize is what a setup downloads for it, in bytes.
	DownloadSize int64 `json:"download_size"`
	// Terms is the address of Google's terms for the browser of a setup.
	Terms string `json:"terms"`
}

// License is Google's license for the platform files.
type License struct {
	ID   string `json:"id"`
	Text string `json:"text"`
}

// SetupEvent is what a setup does now. Kind is waiting, download, interrupted, verify, unpack, prepare, finished or failed.
type SetupEvent struct {
	Kind string `json:"event"`
	// Done and Total are bytes, or for unpack the parts of a package.
	Done  int64 `json:"done"`
	Total int64 `json:"total"`
	// Seconds is the time until the next try, for interrupted.
	Seconds int64 `json:"seconds"`
	// Name is the part that is unpacked.
	Name string `json:"name"`
	// Warning says why apps start slower than they could.
	Warning string `json:"warning"`
	// Error says why the setup failed.
	Error *Error `json:"error"`
}

// flag is a result with one field that is true or false.
type flag map[string]bool

func (f flag) is() bool {
	for _, value := range f {
		return value
	}
	return false
}

type picture struct {
	PNG []byte `json:"png"`
}

type clipboard struct {
	Text string `json:"text"`
}
