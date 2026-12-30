# Strata

A visual disk cleaner and system monitor for Linux, Windows and macOS, built in Rust with GPUI 0.3.0. Explore your computer as a living landscape: storage is layered earth, CPU activity forms mountains, and memory is underground water.

[Download the latest release](https://github.com/Quang-APP/strata/releases/latest)

![Strata Disk: free space, cleanable files and color-coded storage layers](docs/screenshots/disk.png)

## Screenshots

| Disk map | Vitals |
| --- | --- |
| ![Interactive treemap of folders and files in the demo home](docs/screenshots/map.png) | ![Live CPU mountains and memory readings in the Vitals landscape](docs/screenshots/vitals.png) |
| Explore folder sizes and storage usage. | Watch CPU, memory and other system activity. |

The Tools tab also includes application search and native uninstallation, duplicate detection, startup management, cleanup scheduling, history, and disk health.

*Native Strata 0.2.6 screenshots on Linux, using a fictional demo home. Vitals shows actual readings from the test machine.*

App dọn ổ đĩa và xem máy, cho Linux, Windows và macOS. Viết bằng Rust với GPUI 0.3.0.

Cả app là một vùng đất dài. Bầu trời là dung lượng trống, mỗi tầng đất là một loại rác, núi là CPU,
nước ngầm là RAM, magma là GPU, mưa là dữ liệu đang tải về.

## Cài đặt

**Windows** 10 (1903 trở lên) hoặc 11, x64: tải `strata-<version>-windows-x86_64-setup.exe` từ Releases và chạy bộ cài. App cài vào thư mục Programs của người dùng trong LocalAppData, tạo mục Start Menu và mục gỡ trong Settings → Apps, không cần quyền admin. Cài bản mới đè lên giữ nguyên cài đặt và lịch sử; gỡ app cũng giữ các dữ liệu này, chỉ tắt tác vụ nền của bản cài này. Đóng Strata và biểu tượng khay trước khi cập nhật nếu bộ cài yêu cầu. App chưa có chữ ký Authenticode; Windows có thể cảnh báo. Chỉ chạy bản tải từ release chính thức và đối chiếu SHA256SUMS.txt.

Trên Windows, dọn ổ đĩa thủ công dùng Recycle Bin nếu có thể và giữ lại mục không kiểm tra được. Vitals hiển thị từng PID riêng, bộ nhớ working set riêng khi hệ điều hành cung cấp, không gộp và kết thúc các app chỉ vì giống tên. Scheduled cleanup chưa bật do chưa xác minh an toàn file đang dùng; biểu tượng khay và cảnh báo vẫn hoạt động.

**Linux** Zorin OS 18, Ubuntu 24.04 trở lên, hoặc bản x86-64 có glibc từ 2.39:

```sh
version=0.2.9 # thay bằng phiên bản của tệp đã tải
tar xzf "strata-${version}-linux-x86_64.tar.gz"
"./strata-${version}/install.sh"   # gỡ ra: thêm --remove
```

Chỉ ghi vào `~/.local`, không cần sudo. Thiếu thư viện thì: `sudo apt install libxkbcommon-x11-0 libvulkan1`.

**macOS** 12 trở lên: phải build trên máy Mac, vì đóng gói cần công cụ của Apple.

```sh
xcode-select --install                          # nếu chưa có
curl --proto '=https' -sSf https://sh.rustup.rs | sh   # nếu chưa có Rust
packaging/macos/build-app.sh --install
```

Muốn app đọc được Thùng rác và thư mục của app khác thì bật Full Disk Access cho Strata trong System Settings.

## Bốn màn

| Màn | Có gì |
|---|---|
| **Disk** | Bảy tầng rác. Bấm một tầng để xem từng mục, tick rồi bấm Clear |
| **Map** | Bản đồ ổ đĩa. Bấm để vào thư mục, chuột phải để xóa, Ctrl và bấm để chọn nhiều mục |
| **Vitals** | CPU, RAM, GPU, mạng, tốc độ ổ đĩa, pin, danh sách app và nút End. Showcase phóng ra toàn màn hình |
| **Tools** | Sáu công cụ ở dưới |

Thanh bên ở Disk, Vitals và Tools: kéo mép trái để rộng hoặc hẹp, bấm vào mép để thu gọn hoặc mở lại.

| Công cụ | Làm gì |
|---|---|
| Duplicates | Tìm file trên 1 MB giống nhau từng byte trong thư mục cá nhân. Bản thừa vào Trash, luôn giữ lại một bản |
| Apps | Danh sách app kèm icon. Gỡ bằng trình quản lý gói thích hợp; dữ liệu và cài đặt được giữ mặc định |
| Startup | Bật, tắt app khởi động cùng máy |
| Autopilot | Linux: chỉ tự dọn Trash cũ nếu bật rõ ràng và kiểm tra được an toàn. Cache và build cần duyệt thủ công. |
| History | Đã dọn gì, lúc nào, tổng cộng bao nhiêu |
| Disk health | Tuổi thọ, nhiệt độ và lời cảnh báo của từng ổ |

## Các tầng rác

| Tầng | Khi dọn |
|---|---|
| Trash, Recycle Bin | Xóa hẳn. Tick sẵn file bỏ quá 30 ngày |
| App caches, file tạm | Chuyển vào Trash. Tick sẵn nếu đã kiểm tra được |
| Package caches (npm, Cargo, Composer, pip...) | Chuyển vào Trash. Tick sẵn, trừ thứ tải lại lâu và thứ chưa kiểm tra được |
| Build output (`node_modules`, `target`, `vendor`...) | Chuyển vào Trash. Tick sẵn dự án không đụng tới 30 ngày nếu đã kiểm tra được |
| System caches | Chỉ đo. Có nút chép lệnh để bạn tự chạy |
| Old downloads (60 ngày), Large files (100 MB) | Chuyển vào Trash. Không tick sẵn |

Nên đóng trình duyệt và các app đang mở trước khi dọn cache của chúng.

## Phím tắt

`1` đến `4` đổi màn, `F` phóng Vitals ra toàn màn hình, `Esc` đóng hoặc lùi lại, `N` ngày hoặc đêm,
`Delete` xóa mục đang trỏ hoặc đã chọn trong Map,
`Ctrl+Q` thoát. Ở màn Disk: `↑` `↓` chọn tầng, `Space` tick cả tầng, `Enter` dọn, `R` quét lại.

## Quy tắc an toàn

Mọi việc xóa nằm trong `core/src/clean.rs`. Trước khi xóa từng mục, app kiểm tra lại:

- nằm trong thư mục home, trên cùng ổ đĩa, thuộc về bạn, và không đi qua link nào;
- đúng là file hoặc thư mục đã quét, toàn bộ nội dung chưa bị thay hay sửa; nếu không xác minh được, giữ lại;
- không phải `Documents`, `Pictures`, `.ssh`, `.git`... và không chứa chúng, không nằm trên OneDrive hay iCloud;
- thư mục build vẫn có file dự án bên cạnh, và git không theo dõi gì bên trong.

Thêm cho các công cụ mới:

- Map chỉ xóa trong thư mục home, trừ thư mục được bảo vệ, thư mục đồng bộ và phần của app đã cài. Mặc định là chuyển
  vào Trash. Muốn xóa hẳn thì phải bấm xác nhận thêm lần nữa.
- Duplicates so từng byte với bản được giữ ngay trước khi chuyển bản thừa vào Trash.
- Apps chỉ tìm thư mục trùng đúng tên app. Trên Linux, Snap và Flatpak hệ thống dùng cơ chế quyền native.
  APT bắt buộc xác nhận lại danh sách thật trong terminal có khóa quản lý gói; Strata chỉ cho chép lệnh,
  không tự chạy APT với `-y`. Dữ liệu và cài đặt không được tick sẵn. AppImage và RPM chưa biết cách gỡ
  được hiển thị để tự dùng trình gỡ thích hợp. Strata không đọc hoặc lưu mật khẩu.
- Autopilot chỉ có thể dọn Trash cũ sau khi bật tùy chọn và kiểm tra được nội dung cũng như file mở/mmap
  trên Linux; không thể loại trừ hoạt động thì giữ lại. Cache, build output hoặc nền tảng không kiểm tra được
  đều cần duyệt thủ công.
- End trên Linux xác nhận executable và PID đã duyệt, kiểm tra chủ sở hữu, thời điểm bắt đầu, nhóm app,
  dùng pidfd; không xác minh được thì không phát tín hiệu. RSS có thể đếm trùng vùng nhớ dùng chung;
  PSS và bộ nhớ riêng chỉ đọc khi chọn một tiến trình trong chế độ Memory.
- Trước khi xóa hẳn, Strata kiểm tra danh sách nội dung đã duyệt, không đi theo link và không xóa phần mới
  xuất hiện. Không có cam kết chống mọi trường hợp tấn công đồng thời đổi tên file trên Unix.

## App ghi gì vào máy

Thư mục riêng (`~/.local/state/strata`, `%LOCALAPPDATA%\Strata`, `~/Library/Application Support/Strata`):
cài đặt và lịch sử, dạng chữ thường. Đổi giao diện ngày/đêm và kích thước panel được lưu vào thư mục người dùng,
không phụ thuộc thư mục chạy app. Cập nhật bản cài đặt giữ các cài đặt; XDG_STATE_HOME rỗng hoặc tương đối
sẽ dùng ~/.local/state/strata. Khi bạn bật lịch: một timer systemd, một tác vụ Task Scheduler, hoặc một
LaunchAgent. Khi bạn bật icon: một mục khởi động cùng máy. Tắt đi là gỡ sạch. `strata --forget` xóa tất cả.
App không kết nối mạng.

## Số đo

Đo trên máy ảo Linux 4 nhân không có GPU, nên phần đồ họa chạy bằng CPU. Máy có GPU thật sẽ khác.

| | Linux | Windows |
|---|---|---|
| File chạy | 8,0 MB | 4,6 MB |
| Khung hình đầu tiên | khoảng 0,15 giây | chưa đo trên máy thật |
| RAM riêng của app | khoảng 43 MB | chưa đo trên máy thật |
| CPU khi đứng yên ở màn Disk | gần 0% | chưa đo trên máy thật |
| Icon ở khay | khoảng 7 MB RAM, gần 0% CPU | chưa đo trên máy thật |

Tự đo: `STRATA_TRACE=1 strata` in ra thời gian mở.

## Build từ mã nguồn

Cần Rust 1.100 trở lên (GPUI dùng trim_prefix; CI chạy Rust stable). Linux cần thêm `clang` hoặc `gcc`, `libxkbcommon-x11-dev`, `libxcb1-dev`.

```sh
cargo build --release            # target/release/strata
dbus-run-session -- cargo test -p strata-core
python3 tools/demo_home.py /tmp/demo 0.2 && HOME=/tmp/demo cargo run --release
```

Lệnh cuối tạo một thư mục home giả đầy rác để thử thoải mái. Bản Windows build từ Linux:

```sh
sudo apt install mingw-w64 lld && rustup component add rust-src
RUSTC_BOOTSTRAP=1 cargo build --release --target x86_64-pc-windows-gnu \
  -Zbuild-std=std,panic_abort -Zbuild-std-features=optimize_for_size
```

- `core/`: phần đo, dọn và nói chuyện với từng hệ điều hành. Không có giao diện.
- `src/`: cửa sổ, cảnh vẽ, màu, animation.
- `vendor/`: sáu crate GPUI 0.3.0 có sửa nhẹ, xem `vendor/PATCHES.md`.

## Đã thử tới đâu

- **Linux:** chạy trên máy ảo Ubuntu 24.04 không có GPU, pin hay số liệu ổ đĩa. NVIDIA thử với thư viện giả, AMD
  với file giả, sức khỏe ổ đĩa và khay hệ thống với dịch vụ giả.
- **Windows:** chạy trên Wine, chưa chạy trên Windows thật. Chưa kiểm chứng: chuyển file vào Recycle Bin, GPU, sức
  khỏe ổ đĩa, lịch trong Task Scheduler có chạy đúng giờ không.
- **macOS:** code đã qua bước kiểm tra kiểu của trình biên dịch, chưa link và chưa chạy trên máy Mac nào.

Trên Linux, icon app do cairo và librsvg có sẵn trong máy vẽ. Thiếu hai thư viện này thì app hiện chữ cái đầu.

Giới hạn: ổ SATA trên Windows và mọi ổ trên macOS chỉ báo đạt hay sắp hỏng, không có tuổi thọ. Card Intel trên Linux
chỉ có xung nhịp. App từ Microsoft Store gỡ trong Windows Settings. Trên Linux app chưa hỗ trợ trình đọc màn hình.

## Giấy phép

Mã của Strata và GPUI: Apache-2.0. Font Anybody và Geologica: SIL OFL 1.1, xem `assets/fonts`.

