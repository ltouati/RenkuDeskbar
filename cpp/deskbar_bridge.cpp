/*
 * Copyright 2026, RenkuOS Contributors.
 * SPDX-License-Identifier: MIT
 *
 * Native zero-fork C++ bridge for RenkuDeskbar:
 * - BRoster live application enumeration, watching, launching, and quitting
 * - Window enumeration, live scaled previews (BPrivate::get_window_preview),
 *   focus/workspace switching, and per-window close
 * - Native HVIF app icon rasterization (BNodeInfo::GetTrackerIcon)
 * - Event-driven system tray status (Wi-Fi RSSI, Bluetooth, Audio, ACPI
 *   Battery/AC interrupt watch, notification_server unread count, local clock)
 * - Native BDeskbar (application/x-vnd.Be-TSKB) BMessage IPC filter
 */

#include <AppFileInfo.h>
#include <Application.h>
#include <Bitmap.h>
#include <Deskbar.h>
#include <Directory.h>
#include <Drivers.h>
#include <Entry.h>
#include <File.h>
#include <FindDirectory.h>
#include <InterfaceDefs.h>
#include <Looper.h>
#include <MediaDefs.h>
#include <MediaNode.h>
#include <MediaRoster.h>
#include <Message.h>
#include <MessageFilter.h>
#include <Messenger.h>
#include <NetworkAddress.h>
#include <NetworkDevice.h>
#include <NetworkInterface.h>
#include <NetworkNotifications.h>
#include <NetworkRoster.h>
#include <Node.h>
#include <NodeInfo.h>
#include <NodeMonitor.h>
#include <OS.h>
#include <ParameterWeb.h>
#include <Path.h>
#include <Rect.h>
#include <Roster.h>
#include <Screen.h>
#include <Shelf.h>
#include <String.h>
#include <SupportDefs.h>
#include <View.h>
#include <Window.h>

#include <kernel/image.h>
#include <net/if.h>
#include <poll.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <deque>
#include <mutex>
#include <new>
#include <string>
#include <unordered_map>
#include <vector>

// Exact ABI-matching declarations from RenkuOS headers/private/interface/WindowInfo.h
struct window_info {
	team_id		team;
	int32		server_token;
	int32		thread;
	int32		client_token;
	int32		client_port;
	uint32		workspaces;
	int32		layer;
	uint32		feel;
	uint32		flags;
	int32		window_left;
	int32		window_top;
	int32		window_right;
	int32		window_bottom;
	int32		show_hide_level;
	bool		is_mini;
} _PACKED;

struct client_window_info : window_info {
	float		tab_height;
	float		border_size;
	char		name[0];
} _PACKED;

enum window_action {
	B_MINIMIZE_WINDOW,
	B_BRING_TO_FRONT
};

extern void do_window_action(int32 window_id, int32 action, BRect zoomRect, bool zoom);
extern client_window_info* get_window_info(int32 token);

namespace BPrivate {
extern status_t get_window_order(int32 workspace, int32** _tokens, int32* _count);
enum {
	WINDOW_PREVIEW_FIT       = 0x01,
	WINDOW_PREVIEW_DECORATOR = 0x02
};
extern status_t get_window_preview(int32 windowToken, BBitmap* bitmap,
	uint32 flags = 0, BRect* _used = nullptr);
extern status_t keep_window_previews(bool keep);
}

namespace {

static const char* kNotificationServerSig = "application/x-vnd.Haiku-notification_server";
static const char* kBluetoothServerSig = "application/x-vnd.Haiku-bluetooth_server";
static const bigtime_t kIpcTimeout = 350000;

static const uint32 kNotifGetHistory = 'nghi';
static const uint32 kNotifStateChanged = 'nsch';

// Deskbar private protocol constants (DeskbarPrivate.h)
static const uint32 kMsgIsAlwaysOnTop = 'gtop';
static const uint32 kMsgAlwaysOnTop = 'stop';
static const uint32 kMsgIsAutoRaise = 'grse';
static const uint32 kMsgAutoRaise = 'srse';
static const uint32 kMsgIsAutoHide = 'ghid';
static const uint32 kMsgAutoHide = 'shid';
static const uint32 kMsgAddView = 'icon';
static const uint32 kMsgAddAddOn = 'adon';
static const uint32 kMsgHasItem = 'exst';
static const uint32 kMsgGetItemInfo = 'info';
static const uint32 kMsgCountItems = 'cwnt';
static const uint32 kMsgMaxItemSize = 'mxsz';
static const uint32 kMsgRemoveItem = 'remv';
static const uint32 kMsgLocation = 'gloc';
static const uint32 kMsgIsExpanded = 'gexp';
static const uint32 kMsgSetLocation = 'sloc';
static const uint32 kMsgExpand = 'sexp';
static const uint32 kMsgItemLocation = 'iloc';
static const uint32 kMsgRealignReplicants = 'Algn';

// Internal messages dispatched asynchronously onto Window 0's RenkuReplicantTray
static const uint32 kMsgLoadSavedReplicants = 'rldr';
static const uint32 kMsgTrayConfigure = 'rtcf';
// Temporary Deskbar visibility toggle during workspace slide transitions
static const uint32 kMsgSetSlideHidden = 'RShd';
static constexpr bigtime_t kSlideHideWatchdogUs = 2500000LL;

// Layout constants mirrored 1-for-1 in src/replicants.rs
static constexpr float kMaxReplicantWidth = 129.0f;
static constexpr float kMaxReplicantHeight = 20.0f;
static constexpr float kAcceptMaxHeight = 26.0f;
static constexpr float kHorizTrayHeight = 26.0f;
static constexpr float kHorizItemGap = 6.0f;
static constexpr float kHorizPadX = 4.0f;
static constexpr float kVertRowHeight = 24.0f;
static constexpr float kVertItemGap = 6.0f;
static constexpr float kVertRowGap = 4.0f;
static constexpr float kVertPadX = 2.0f;

static const char* kReplicantSettingsDir = "deskbar";
static const char* kReplicantSettingsFile = "replicants";
static const char* kReplicantPathField = "replicant_path";
static const char* kInstantiateEntrySym = "instantiate_deskbar_entry";
static const char* kInstantiateItemSym = "instantiate_deskbar_item";

// Watcher event bitmask returned to Rust
static constexpr uint32_t kEvApps       = 1u << 0;
static constexpr uint32_t kEvTray       = 1u << 1;
static constexpr uint32_t kEvNotif      = 1u << 2;
static constexpr uint32_t kEvPower      = 1u << 3;
static constexpr uint32_t kEvIpc        = 1u << 4;
static constexpr uint32_t kEvReplicants    = 1u << 5;
static constexpr uint32_t kEvTrayClick     = 1u << 6;
static constexpr uint32_t kEvScreenChanged = 1u << 7;

// ACPI battery ioctls
enum {
	kIoctlIdentifyDevice = B_DEVICE_OP_CODES_END + 20001,
	kIoctlGetBatteryInfo,
	kIoctlGetExtendedBatteryInfo,
};

static const uint32 kBatteryDischarging = 0x01;
static const uint32 kBatteryCharging = 0x02;

struct AcpiBatteryInfo {
	uint32 state;
	uint32 current_rate;
	uint32 capacity;
	uint32 voltage;
};

struct AcpiExtendedBatteryInfo {
	uint32 power_unit;
	uint32 design_capacity;
	uint32 last_full_charge;
	uint32 technology;
	uint32 design_voltage;
	uint32 design_capacity_warning;
	uint32 design_capacity_low;
	uint32 capacity_granularity_1;
	uint32 capacity_granularity_2;
	char   model_number[32];
	char   serial_number[32];
	char   type[32];
	char   oem_info[32];
	uint16 revision;
	uint32 cycles;
	uint32 accuracy;
	uint32 max_sampling_time;
	uint32 min_sampling_time;
	uint32 max_average_interval;
	uint32 min_average_interval;
	uint32 swapping_capability;
};

static void
copy_str(char* dst, size_t cap, const char* src)
{
	if (dst == nullptr || cap == 0)
		return;
	if (src == nullptr) {
		dst[0] = '\0';
		return;
	}
	strlcpy(dst, src, cap);
}

static bool
is_candidate_window(const client_window_info* info, team_id selfTeam)
{
	if (info == nullptr || info->team <= 0 || info->team == selfTeam)
		return false;
	if (info->feel != B_NORMAL_WINDOW_FEEL)
		return false;
	if (info->show_hide_level > 0 && !info->is_mini)
		return false;
	int32 w = info->window_right - info->window_left;
	int32 h = info->window_bottom - info->window_top;
	if (w < 40 || h < 30)
		return false;
	// Exclude Tracker's full-screen Desktop window
	if (info->tab_height <= 0.0f && info->border_size <= 0.0f
		&& std::strcmp(info->name, "Desktop") == 0) {
		return false;
	}
	return true;
}

static bool
read_acpi_ac_online(bool* outOnline)
{
	BDirectory dir("/dev/power/acpi_ac");
	BEntry entry;
	if (dir.InitCheck() != B_OK || dir.GetNextEntry(&entry) != B_OK)
		return false;
	BPath path;
	if (entry.GetPath(&path) != B_OK)
		return false;
	int fd = open(path.Path(), O_RDONLY);
	if (fd < 0)
		return false;
	uint8_t statusByte = 0;
	ssize_t n = read(fd, &statusByte, 1);
	close(fd);
	if (n != 1)
		return false;
	if (outOnline != nullptr)
		*outOnline = (statusByte != 0);
	return true;
}

// Event-driven watcher looper
static std::mutex gWatcherMutex;
static std::atomic<uint32_t> gWatcherEvents{0};
static BLooper* gWatcherLooper = nullptr;

class DeskbarWatcherLooper : public BLooper {
public:
	DeskbarWatcherLooper()
		:
		BLooper("renku_deskbar_watcher")
	{
	}

	void MessageReceived(BMessage* message) override
	{
		if (message == nullptr)
			return;
		switch (message->what) {
			case B_SOME_APP_LAUNCHED:
			case B_SOME_APP_QUIT:
			case B_SOME_APP_ACTIVATED:
				gWatcherEvents.fetch_or(kEvApps, std::memory_order_release);
				return;
			case kNotifStateChanged:
				gWatcherEvents.fetch_or(kEvNotif, std::memory_order_release);
				return;
			case B_NETWORK_MONITOR:
			case B_MEDIA_NEW_PARAMETER_VALUE:
			case B_MEDIA_WEB_CHANGED:
			case B_MEDIA_NODE_CREATED:
			case B_MEDIA_NODE_DELETED:
				gWatcherEvents.fetch_or(kEvTray, std::memory_order_release);
				return;
			default:
				BLooper::MessageReceived(message);
				break;
		}
	}
};

// BDeskbar IPC protocol state & native Haiku BShelf replicant tray
struct DeskbarIpcCommand {
	int32_t kind;   // 1=SetLocation, 2=Expand, 3=AlwaysOnTop, 4=AutoRaise, 5=AutoHide
	int32_t value;
	uint8_t flag;
};

static std::mutex gIpcMutex;
static int32_t gIpcLocation = 1; // B_DESKBAR_BOTTOM
static bool gIpcExpanded = true;
static bool gIpcAlwaysOnTop = true;
static bool gIpcAutoRaise = false;
static bool gIpcAutoHide = false;
static std::deque<DeskbarIpcCommand> gIpcCommands;
static BMessageFilter* gDeskbarFilter = nullptr;
static BMessenger gTrayMessenger;

static std::mutex gTrayMetricsMutex;
static uint32_t gTrayCount = 0;
static float gTrayContentW = 0.0f;
static float gTrayContentH = 0.0f;
static std::atomic<bigtime_t> gSlideHideDeadlineUs{0};

static rgb_color
rgb_from_hex(uint32_t hex)
{
	rgb_color c;
	c.red = static_cast<uint8>((hex >> 16) & 0xFFu);
	c.green = static_cast<uint8>((hex >> 8) & 0xFFu);
	c.blue = static_cast<uint8>(hex & 0xFFu);
	c.alpha = 255;
	return c;
}

class RenkuReplicantTray;

class TrayClickFilter : public BMessageFilter {
public:
	explicit TrayClickFilter(BView* tray)
		:
		BMessageFilter(B_ANY_DELIVERY, B_ANY_SOURCE),
		fTray(tray)
	{
	}

	filter_result Filter(BMessage* message, BHandler** target) override
	{
		if (message == nullptr)
			return B_DISPATCH_MESSAGE;
		if (message->what == B_SCREEN_CHANGED) {
			gWatcherEvents.fetch_or(kEvScreenChanged, std::memory_order_release);
			return B_DISPATCH_MESSAGE;
		}
		if (message->what == B_MOUSE_DOWN && fTray != nullptr
			&& target != nullptr && *target != nullptr) {
			BView* view = dynamic_cast<BView*>(*target);
			for (BView* cur = view; cur != nullptr; cur = cur->Parent()) {
				if (cur == fTray) {
					gWatcherEvents.fetch_or(kEvTrayClick, std::memory_order_release);
					break;
				}
			}
		}
		return B_DISPATCH_MESSAGE;
	}

private:
	BView* fTray;
};

class RenkuReplicantShelf : public BShelf {
public:
	explicit RenkuReplicantShelf(RenkuReplicantTray* parent);
	~RenkuReplicantShelf() override = default;

	void MessageReceived(BMessage* message) override;
	bool CanAcceptReplicantView(BRect frame, BView* view,
		BMessage* message) const override;
	BPoint AdjustReplicantBy(BRect frame, BMessage* message) const override;

private:
	RenkuReplicantTray* fParent;
};

class RenkuReplicantTray : public BView {
public:
	RenkuReplicantTray(BRect frame, rgb_color barBg, rgb_color barFg,
		bool verticalWrap, bool persistSettings)
		:
		BView(frame, "Status", B_FOLLOW_NONE,
			B_WILL_DRAW | B_FRAME_EVENTS | B_FULL_UPDATE_ON_RESIZE),
		fShelf(nullptr),
		fClickFilter(nullptr),
		fBarBg(barBg),
		fBarFg(barFg),
		fVerticalWrap(verticalWrap),
		fWrapWidth(std::max(64.0f, frame.Width() + 1.0f)),
		fPersistSettings(persistSettings),
		fLoadedInitial(false),
		fContentW(0.0f),
		fContentH(0.0f)
	{
		SetViewColor(fBarBg);
		SetLowColor(fBarBg);
		SetHighColor(fBarFg);
		fShelf = new (std::nothrow) RenkuReplicantShelf(this);
	}

	~RenkuReplicantTray() override
	{
		delete fShelf;
		fShelf = nullptr;
	}

	void AttachedToWindow() override
	{
		BView::AttachedToWindow();
		SetViewColor(fBarBg);
		SetLowColor(fBarBg);
		SetHighColor(fBarFg);
		SetDrawingMode(B_OP_COPY);

		if (Window() != nullptr) {
			Window()->SetPulseRate(1000000);
			if (fClickFilter == nullptr) {
				fClickFilter = new (std::nothrow) TrayClickFilter(this);
				if (fClickFilter != nullptr)
					Window()->AddCommonFilter(fClickFilter);
			}
			{
				std::lock_guard<std::mutex> lock(gIpcMutex);
				gTrayMessenger = BMessenger(this, Window());
			}
			if (!fLoadedInitial) {
				fLoadedInitial = true;
				Window()->PostMessage(kMsgLoadSavedReplicants, this);
			}
		}
	}

	void DetachedFromWindow() override
	{
		{
			std::lock_guard<std::mutex> lock(gIpcMutex);
			gTrayMessenger = BMessenger();
		}
		if (Window() != nullptr) {
			stop_watching(this, Window());
			if (fClickFilter != nullptr) {
				Window()->RemoveCommonFilter(fClickFilter);
				delete fClickFilter;
				fClickFilter = nullptr;
			}
		}
		fItems.clear();
		{
			std::lock_guard<std::mutex> lock(gTrayMetricsMutex);
			gTrayCount = 0;
			gTrayContentW = 0.0f;
			gTrayContentH = 0.0f;
		}
		BView::DetachedFromWindow();
	}

	void Draw(BRect updateRect) override
	{
		SetHighColor(fBarBg);
		FillRect(updateRect);
		SetHighColor(fBarFg);
	}

	bool AcceptAddon(BRect replicantFrame, BMessage* message)
	{
		if (message == nullptr)
			return false;
		float h = replicantFrame.Height() + 1.0f;
		if (h > kAcceptMaxHeight)
			return false;
		message->RemoveName("_pjp_loc");
		message->AddPoint("_pjp_loc", BPoint(kHorizPadX, 2.0f));
		return true;
	}

	status_t ItemInfo(int32 id, const char** outName) const
	{
		if (id < 0 || outName == nullptr)
			return B_BAD_VALUE;
		int32 index = -1;
		int32 foundId = -1;
		BView* view = _ViewAt(&index, &foundId, id, false);
		if (view != nullptr && view->Name() != nullptr) {
			*outName = view->Name();
			return B_OK;
		}
		return B_ERROR;
	}

	status_t ItemInfo(const char* name, int32* outId) const
	{
		if (name == nullptr || name[0] == '\0' || outId == nullptr)
			return B_BAD_VALUE;
		int32 index = -1;
		BView* view = _ViewAt(&index, outId, name);
		return view != nullptr ? B_OK : B_ERROR;
	}

	status_t ItemInfo(int32 index, const char** outName, int32* outId) const
	{
		if (index < 0 || outName == nullptr || outId == nullptr || fShelf == nullptr)
			return B_BAD_VALUE;
		BView* view = nullptr;
		uint32 uid = 0;
		fShelf->ReplicantAt(index, &view, &uid, nullptr);
		if (view != nullptr && view->Name() != nullptr) {
			*outName = view->Name();
			*outId = static_cast<int32>(uid);
			return B_OK;
		}
		return B_ERROR;
	}

	bool IconExists(int32 target, bool byIndex = false) const
	{
		int32 index = -1;
		int32 id = -1;
		return _ViewAt(&index, &id, target, byIndex) != nullptr && index >= 0;
	}

	bool IconExists(const char* name) const
	{
		if (name == nullptr || name[0] == '\0')
			return false;
		int32 index = -1;
		int32 id = -1;
		return _ViewAt(&index, &id, name) != nullptr && index >= 0;
	}

	int32 ReplicantCount() const
	{
		return fShelf != nullptr ? fShelf->CountReplicants() : 0;
	}

	void RemoveIcon(int32 target, bool byIndex = false)
	{
		if (target < 0 || fShelf == nullptr)
			return;
		int32 index = -1;
		int32 id = -1;
		BView* view = _ViewAt(&index, &id, target, byIndex);
		if (view != nullptr && index >= 0) {
			_RemoveRecord(id);
			fShelf->DeleteReplicant(index);
			RealignReplicants();
			_PublishMetrics(true);
			Invalidate();
		}
	}

	void RemoveIcon(const char* name)
	{
		if (name == nullptr || name[0] == '\0' || fShelf == nullptr)
			return;
		int32 index = -1;
		int32 id = -1;
		BView* view = _ViewAt(&index, &id, name);
		if (view != nullptr && index >= 0) {
			_RemoveRecord(id);
			fShelf->DeleteReplicant(index);
			RealignReplicants();
			_PublishMetrics(true);
			Invalidate();
		}
	}

	void RealignReplicants()
	{
		if (fShelf == nullptr)
			return;
		int32 count = fShelf->CountReplicants();
		if (count <= 0) {
			fContentW = 0.0f;
			fContentH = 0.0f;
			return;
		}

		float padX = fVerticalWrap ? kVertPadX : kHorizPadX;
		float itemGap = fVerticalWrap ? kVertItemGap : kHorizItemGap;
		float rowH = fVerticalWrap ? kVertRowHeight : kHorizTrayHeight;
		float rowGap = fVerticalWrap ? kVertRowGap : 0.0f;
		float maxRowW = fVerticalWrap ? std::max(fWrapWidth, 64.0f) : 100000.0f;

		float cursorX = padX;
		int32 rowIdx = 0;
		float maxUsedW = 0.0f;

		for (int32 i = 0; i < count; ++i) {
			BView* view = nullptr;
			fShelf->ReplicantAt(i, &view);
			if (view == nullptr)
				continue;

			BRect fr = view->Frame();
			float rw = std::max(1.0f, fr.Width() + 1.0f);
			float rh = std::max(1.0f, fr.Height() + 1.0f);

			if (fVerticalWrap && cursorX > padX && (cursorX + rw + padX) > maxRowW) {
				rowIdx++;
				cursorX = padX;
			}

			float rowY = static_cast<float>(rowIdx) * (rowH + rowGap);
			float y = rowY + std::floor(std::max(0.0f, (rowH - rh) * 0.5f));
			BPoint targetPt(std::floor(cursorX), y);
			if (fr.LeftTop() != targetPt)
				view->MoveTo(targetPt);

			maxUsedW = std::max(maxUsedW, cursorX + rw + padX);
			cursorX += rw + itemGap;
		}

		fContentW = std::ceil(maxUsedW);
		fContentH = std::ceil(
			static_cast<float>(rowIdx + 1) * rowH + static_cast<float>(rowIdx) * rowGap);
	}

	void MessageReceived(BMessage* message) override
	{
		if (message == nullptr)
			return;
		switch (message->what) {
			case kMsgLoadSavedReplicants:
				_InitAddOnSupport();
				return;

			case kMsgTrayConfigure:
				_HandleConfigure(message);
				return;

			case kMsgSetSlideHidden: {
				bool hidden = false;
				message->FindBool("hidden", &hidden);
				if (Window() != nullptr) {
					if (hidden) {
						gSlideHideDeadlineUs.store(
							system_time() + kSlideHideWatchdogUs,
							std::memory_order_release);
						gWatcherEvents.fetch_or(kEvTrayClick, std::memory_order_release);
						if (!Window()->IsHidden()) {
							Window()->Hide();
							Window()->Sync();
						}
					} else {
						gSlideHideDeadlineUs.store(0, std::memory_order_release);
						if (Window()->IsHidden()) {
							Window()->Show();
							Window()->Sync();
						}
					}
				}
				if (message->IsSourceWaiting()) {
					BMessage reply(B_REPLY);
					reply.AddInt32("error", B_OK);
					message->SendReply(&reply);
				}
				return;
			}

			case kMsgRealignReplicants:
				RealignReplicants();
				_PublishMetrics(false);
				Invalidate();
				return;

			case B_NODE_MONITOR:
				_HandleNodeMonitor(message);
				return;

			case kMsgAddAddOn: {
				entry_ref ref;
				status_t err = B_BAD_VALUE;
				int32 id = -1;
				if (message->FindRef("addon", &ref) == B_OK) {
					BEntry entry(&ref, true);
					if (entry.InitCheck() == B_OK && entry.Exists())
						err = _LoadAddOn(&entry, &id, true);
					else
						err = B_ENTRY_NOT_FOUND;
				}
				if (message->IsSourceWaiting()) {
					BMessage reply(B_REPLY);
					if (err == B_OK)
						reply.AddInt32("id", id);
					reply.AddInt32("error", err);
					message->SendReply(&reply);
				}
				return;
			}

			case kMsgAddView: {
				status_t err = B_BAD_VALUE;
				int32 id = -1;
				BMessage* archive = new (std::nothrow) BMessage();
				if (archive != nullptr) {
					if (message->FindMessage("view", archive) == B_OK) {
						err = _AddIcon(archive, &id, nullptr, nullptr);
						if (err != B_OK)
							delete archive;
					} else {
						delete archive;
					}
				} else {
					err = B_NO_MEMORY;
				}
				if (message->IsSourceWaiting()) {
					BMessage reply(B_REPLY);
					if (err == B_OK)
						reply.AddInt32("id", id);
					reply.AddInt32("error", err);
					message->SendReply(&reply);
				}
				return;
			}

			case kMsgRemoveItem: {
				int32 id = -1;
				const char* name = nullptr;
				if (message->FindInt32("id", &id) == B_OK)
					RemoveIcon(id);
				else if (message->FindString("name", &name) == B_OK && name != nullptr)
					RemoveIcon(name);
				return;
			}

			case kMsgHasItem: {
				bool exists = false;
				int32 id = -1;
				const char* name = nullptr;
				if (message->FindInt32("id", &id) == B_OK)
					exists = IconExists(id);
				else if (message->FindString("name", &name) == B_OK && name != nullptr)
					exists = IconExists(name);
				if (message->IsSourceWaiting()) {
					BMessage reply(B_REPLY);
					reply.AddBool("exists", exists);
					message->SendReply(&reply);
				}
				return;
			}

			case kMsgGetItemInfo: {
				BMessage reply(B_REPLY);
				int32 id = -1;
				const char* name = nullptr;
				if (message->FindInt32("id", &id) == B_OK) {
					const char* foundName = nullptr;
					if (ItemInfo(id, &foundName) == B_OK && foundName != nullptr)
						reply.AddString("name", foundName);
				} else if (message->FindString("name", &name) == B_OK && name != nullptr) {
					int32 foundId = -1;
					if (ItemInfo(name, &foundId) == B_OK)
						reply.AddInt32("id", foundId);
				}
				if (message->IsSourceWaiting())
					message->SendReply(&reply);
				return;
			}

			case kMsgCountItems: {
				if (message->IsSourceWaiting()) {
					BMessage reply(B_REPLY);
					reply.AddInt32("count", ReplicantCount());
					message->SendReply(&reply);
				}
				return;
			}

			case kMsgMaxItemSize: {
				if (message->IsSourceWaiting()) {
					BMessage reply(B_REPLY);
					reply.AddFloat("width", kMaxReplicantWidth);
					reply.AddFloat("height", kMaxReplicantHeight);
					message->SendReply(&reply);
				}
				return;
			}

			case kMsgItemLocation: {
				BMessage reply(B_REPLY);
				int32 id = -1;
				const char* name = nullptr;
				int32 index = -1;
				int32 foundId = -1;
				BView* view = nullptr;
				if (message->FindInt32("id", &id) == B_OK)
					view = _ViewAt(&index, &foundId, id, false);
				else if (message->FindString("name", &name) == B_OK && name != nullptr)
					view = _ViewAt(&index, &foundId, name);
				if (view != nullptr)
					reply.AddRect("frame", ConvertToScreen(view->Frame()));
				if (message->IsSourceWaiting())
					message->SendReply(&reply);
				return;
			}

			default:
				BView::MessageReceived(message);
				break;
		}
	}

private:
	struct ReplicantRecord {
		int32 id = -1;
		bool isAddOn = false;
		entry_ref entryRef;
		node_ref nodeRef;
		std::string path;
	};

	BView* _ViewAt(int32* outIndex, int32* outId, int32 target, bool byIndex) const
	{
		if (outIndex != nullptr)
			*outIndex = -1;
		if (fShelf == nullptr)
			return nullptr;
		BView* view = nullptr;
		if (byIndex) {
			uint32 uid = 0;
			if (fShelf->ReplicantAt(target, &view, &uid) != nullptr && view != nullptr) {
				if (outIndex != nullptr)
					*outIndex = target;
				if (outId != nullptr)
					*outId = static_cast<int32>(uid);
				return view;
			}
			return nullptr;
		}
		int32 count = fShelf->CountReplicants();
		for (int32 i = count - 1; i >= 0; --i) {
			uint32 uid = 0;
			fShelf->ReplicantAt(i, &view, &uid);
			if (static_cast<int32>(uid) == target && view != nullptr) {
				if (outIndex != nullptr)
					*outIndex = i;
				if (outId != nullptr)
					*outId = static_cast<int32>(uid);
				return view;
			}
		}
		return nullptr;
	}

	BView* _ViewAt(int32* outIndex, int32* outId, const char* name) const
	{
		if (outIndex != nullptr)
			*outIndex = -1;
		if (outId != nullptr)
			*outId = -1;
		if (fShelf == nullptr || name == nullptr || name[0] == '\0')
			return nullptr;
		int32 count = fShelf->CountReplicants();
		for (int32 i = count - 1; i >= 0; --i) {
			BView* view = nullptr;
			uint32 uid = 0;
			fShelf->ReplicantAt(i, &view, &uid);
			if (view != nullptr && view->Name() != nullptr
				&& std::strcmp(name, view->Name()) == 0) {
				if (outIndex != nullptr)
					*outIndex = i;
				if (outId != nullptr)
					*outId = static_cast<int32>(uid);
				return view;
			}
		}
		return nullptr;
	}

	bool _HasNodeRef(const node_ref& nodeRef) const
	{
		for (const auto& item : fItems) {
			if (item.nodeRef == nodeRef)
				return true;
		}
		return false;
	}

	void _ApplyThemeToReplicant(BView* view)
	{
		if (view == nullptr)
			return;
		if ((view->Flags() & B_TRANSPARENT_BACKGROUND) == 0
			&& view->ViewColor() != B_TRANSPARENT_COLOR) {
			view->SetViewColor(fBarBg);
			view->SetLowColor(fBarBg);
		}
		view->Invalidate();
	}

	void _ApplyThemeToAll()
	{
		SetViewColor(fBarBg);
		SetLowColor(fBarBg);
		SetHighColor(fBarFg);
		if (fShelf != nullptr) {
			int32 count = fShelf->CountReplicants();
			for (int32 i = 0; i < count; ++i) {
				BView* view = nullptr;
				fShelf->ReplicantAt(i, &view);
				_ApplyThemeToReplicant(view);
			}
		}
		Invalidate();
	}

	void _HandleConfigure(BMessage* message)
	{
		float x = 0.0f, y = 0.0f, w = 0.0f, h = 0.0f;
		bool visible = false;
		uint32 bgHex = 0, fgHex = 0;
		bool verticalWrap = fVerticalWrap;

		message->FindFloat("x", &x);
		message->FindFloat("y", &y);
		message->FindFloat("w", &w);
		message->FindFloat("h", &h);
		message->FindBool("visible", &visible);
		message->FindUInt32("bg_rgb", &bgHex);
		message->FindUInt32("fg_rgb", &fgHex);
		message->FindBool("vertical_wrap", &verticalWrap);

		rgb_color nextBg = rgb_from_hex(bgHex);
		rgb_color nextFg = rgb_from_hex(fgHex);
		bool themeChanged = (nextBg != fBarBg || nextFg != fBarFg);
		fBarBg = nextBg;
		fBarFg = nextFg;

		bool wrapChanged = (verticalWrap != fVerticalWrap);
		float nextWrapW = verticalWrap ? std::max(64.0f, w) : fWrapWidth;
		if (verticalWrap && std::fabs(nextWrapW - fWrapWidth) >= 1.0f) {
			fWrapWidth = nextWrapW;
			wrapChanged = true;
		}
		fVerticalWrap = verticalWrap;

		if (visible && w >= 1.0f && h >= 1.0f) {
			BRect cur = Frame();
			float targetW = std::max(0.0f, w - 1.0f);
			float targetH = std::max(0.0f, h - 1.0f);
			if (std::fabs(cur.left - x) >= 0.5f || std::fabs(cur.top - y) >= 0.5f)
				MoveTo(x, y);
			if (std::fabs(cur.Width() - targetW) >= 0.5f
				|| std::fabs(cur.Height() - targetH) >= 0.5f) {
				ResizeTo(targetW, targetH);
			}
			if (IsHidden(this))
				Show();
		} else {
			if (!IsHidden(this))
				Hide();
		}

		if (wrapChanged) {
			RealignReplicants();
			_PublishMetrics(false);
		}
		if (themeChanged) {
			_ApplyThemeToAll();
		} else if (visible) {
			Invalidate();
		}
	}

	void _PublishMetrics(bool forceNotify)
	{
		uint32_t cnt = static_cast<uint32_t>(std::max<int32>(0, ReplicantCount()));
		bool changed = forceNotify;
		{
			std::lock_guard<std::mutex> lock(gTrayMetricsMutex);
			if (gTrayCount != cnt
				|| std::fabs(gTrayContentW - fContentW) >= 0.5f
				|| std::fabs(gTrayContentH - fContentH) >= 0.5f) {
				changed = true;
			}
			gTrayCount = cnt;
			gTrayContentW = fContentW;
			gTrayContentH = fContentH;
		}
		if (changed)
			gWatcherEvents.fetch_or(kEvReplicants, std::memory_order_release);
	}

	bool _SettingsPath(BPath* outPath, bool createDir) const
	{
		if (outPath == nullptr)
			return false;
		if (find_directory(B_USER_SETTINGS_DIRECTORY, outPath) != B_OK)
			return false;
		if (outPath->Append(kReplicantSettingsDir) != B_OK)
			return false;
		if (createDir)
			mkdir(outPath->Path(), 0755);
		return outPath->Append(kReplicantSettingsFile) == B_OK;
	}

	void _SaveSettings()
	{
		if (!fPersistSettings)
			return;
		BPath path;
		if (!_SettingsPath(&path, true))
			return;
		BString tmpPath;
		tmpPath.SetToFormat("%s.tmp.%d", path.Path(), static_cast<int>(getpid()));
		BFile file(tmpPath.String(), B_READ_WRITE | B_CREATE_FILE | B_ERASE_FILE);
		if (file.InitCheck() != B_OK)
			return;
		if (fAddOnSettings.Flatten(&file) == B_OK) {
			file.Sync();
			file.Unset();
			if (rename(tmpPath.String(), path.Path()) != 0)
				unlink(tmpPath.String());
		} else {
			file.Unset();
			unlink(tmpPath.String());
		}
	}

	void _InitAddOnSupport()
	{
		BPath path;
		if (_SettingsPath(&path, false)) {
			BFile file(path.Path(), B_READ_ONLY);
			if (file.InitCheck() == B_OK && fAddOnSettings.Unflatten(&file) == B_OK) {
				BString repPath;
				for (int32 i = 0;
					fAddOnSettings.FindString(kReplicantPathField, i, &repPath) == B_OK;
					++i) {
					BEntry entry(repPath.String(), true);
					if (entry.InitCheck() == B_OK && entry.Exists()) {
						int32 id = -1;
						status_t st = _LoadAddOn(&entry, &id, false);
						if (st != B_OK) {
							std::fprintf(stderr,
								"[RenkuDeskbar] replicant load skipped (%s): %s\n",
								repPath.String(), strerror(st));
						}
					}
				}
			}
		}
		RealignReplicants();
		_PublishMetrics(true);
		_ApplyThemeToAll();
	}

	status_t _LoadAddOn(BEntry* entry, int32* outId, bool addToSettings)
	{
		if (entry == nullptr)
			return B_BAD_VALUE;

		node_ref nodeRef;
		if (entry->GetNodeRef(&nodeRef) == B_OK && _HasNodeRef(nodeRef))
			return B_NAME_IN_USE;

		BPath path;
		status_t status = entry->GetPath(&path);
		if (status != B_OK)
			return status;

		image_id image = load_add_on(path.Path());
		if (image < B_OK)
			return image;

		BView* (*entryFn)(image_id, const entry_ref*, float, float) = nullptr;
		BView* (*itemFn)(float, float) = nullptr;
		BView* view = nullptr;

		entry_ref ref;
		entry->GetRef(&ref);

		if (get_image_symbol(image, kInstantiateEntrySym, B_SYMBOL_TYPE_TEXT,
				reinterpret_cast<void**>(&entryFn)) >= B_OK
			&& entryFn != nullptr) {
			view = (*entryFn)(image, &ref, kMaxReplicantWidth, kMaxReplicantHeight);
		} else if (get_image_symbol(image, kInstantiateItemSym, B_SYMBOL_TYPE_TEXT,
				reinterpret_cast<void**>(&itemFn)) >= B_OK
			&& itemFn != nullptr) {
			view = (*itemFn)(kMaxReplicantWidth, kMaxReplicantHeight);
		} else {
			unload_add_on(image);
			return B_ERROR;
		}

		if (view == nullptr || IconExists(view->Name())) {
			delete view;
			unload_add_on(image);
			return view == nullptr ? B_ERROR : B_NAME_IN_USE;
		}

		BMessage* data = new (std::nothrow) BMessage();
		if (data == nullptr) {
			delete view;
			unload_add_on(image);
			return B_NO_MEMORY;
		}
		status = view->Archive(data);
		delete view;
		if (status != B_OK) {
			delete data;
			unload_add_on(image);
			return status;
		}

		int32 id = -1;
		status = _AddIcon(data, &id, &ref, path.Path());
		if (status != B_OK) {
			delete data;
			return status;
		}
		if (outId != nullptr)
			*outId = id;

		if (addToSettings && fPersistSettings) {
			bool alreadySaved = false;
			BString saved;
			for (int32 i = 0;
				fAddOnSettings.FindString(kReplicantPathField, i, &saved) == B_OK;
				++i) {
				if (saved == path.Path()) {
					alreadySaved = true;
					break;
				}
			}
			if (!alreadySaved) {
				fAddOnSettings.AddString(kReplicantPathField, path.Path());
				_SaveSettings();
			}
		}

		return B_OK;
	}

	status_t _AddIcon(BMessage* archive, int32* outId, const entry_ref* addOn,
		const char* addOnPath)
	{
		if (archive == nullptr || fShelf == nullptr)
			return B_BAD_VALUE;

		const char* archivedName = nullptr;
		if (archive->FindString("_name", &archivedName) == B_OK
			&& archivedName != nullptr && IconExists(archivedName)) {
			return B_NAME_IN_USE;
		}

		entry_ref ref;
		bool haveRef = false;
		if (addOn != nullptr) {
			ref = *addOn;
			haveRef = true;
		} else {
			const char* signature = nullptr;
			if (archive->FindString("add_on", &signature) == B_OK
				&& signature != nullptr && be_roster != nullptr
				&& be_roster->FindApp(signature, &ref) == B_OK) {
				haveRef = true;
			}
		}

		node_ref nodeRef = {};
		if (haveRef) {
			BEntry resolved(&ref, true);
			if (resolved.InitCheck() == B_OK) {
				resolved.GetNodeRef(&nodeRef);
				resolved.GetRef(&ref);
			}
		}

		if (archive->what == B_ARCHIVED_OBJECT)
			archive->what = 0;

		status_t status = fShelf->AddReplicant(archive, BPoint(1, 1));
		if (status != B_OK)
			return status;

		int32 count = fShelf->CountReplicants();
		BView* view = nullptr;
		uint32 uid = 0;
		fShelf->ReplicantAt(count - 1, &view, &uid, nullptr);
		int32 assignedId = static_cast<int32>(uid);
		if (outId != nullptr)
			*outId = assignedId;

		_ApplyThemeToReplicant(view);

		ReplicantRecord rec;
		rec.id = assignedId;
		rec.isAddOn = (addOn != nullptr);
		if (haveRef)
			rec.entryRef = ref;
		rec.nodeRef = nodeRef;
		if (addOnPath != nullptr)
			rec.path = addOnPath;
		fItems.push_back(std::move(rec));

		if (addOn != nullptr && nodeRef.node != 0 && Window() != nullptr)
			watch_node(&nodeRef, B_WATCH_NAME | B_WATCH_ATTR, this, Window());

		RealignReplicants();
		_PublishMetrics(true);
		Invalidate();
		return B_OK;
	}

	void _RemoveRecord(int32 id)
	{
		for (auto it = fItems.begin(); it != fItems.end(); ++it) {
			if (it->id != id)
				continue;
			if (it->isAddOn) {
				if (Window() != nullptr && it->nodeRef.node != 0)
					watch_node(&it->nodeRef, B_STOP_WATCHING, this, Window());
				if (fPersistSettings) {
					BString targetPath(it->path.c_str());
					if (targetPath.IsEmpty()) {
						BPath p(&it->entryRef);
						if (p.InitCheck() == B_OK)
							targetPath = p.Path();
					}
					if (!targetPath.IsEmpty()) {
						BString stored;
						for (int32 i = 0;
							fAddOnSettings.FindString(kReplicantPathField, i, &stored)
								== B_OK;
							++i) {
							if (stored == targetPath) {
								fAddOnSettings.RemoveData(kReplicantPathField, i);
								_SaveSettings();
								break;
							}
						}
					}
				}
			}
			fItems.erase(it);
			break;
		}
	}

	void _HandleNodeMonitor(BMessage* message)
	{
		int32 opcode = 0;
		if (message->FindInt32("opcode", &opcode) != B_OK)
			return;
		if (opcode == B_ENTRY_REMOVED) {
			node_ref nodeRef = {};
			if (message->FindInt32("device", &nodeRef.device) == B_OK
				&& message->FindInt64("node", &nodeRef.node) == B_OK) {
				for (auto& item : fItems) {
					if (item.nodeRef == nodeRef) {
						if (be_roster != nullptr && be_roster->IsRunning(&item.entryRef))
							break;
						int32 rid = item.id;
						RemoveIcon(rid);
						break;
					}
				}
			}
		}
	}

	RenkuReplicantShelf* fShelf;
	TrayClickFilter* fClickFilter;
	std::vector<ReplicantRecord> fItems;
	BMessage fAddOnSettings;
	rgb_color fBarBg;
	rgb_color fBarFg;
	bool fVerticalWrap;
	float fWrapWidth;
	bool fPersistSettings;
	bool fLoadedInitial;
	float fContentW;
	float fContentH;
};

RenkuReplicantShelf::RenkuReplicantShelf(RenkuReplicantTray* parent)
	:
	BShelf(parent, false, "DeskbarShelf"),
	fParent(parent)
{
	SetAllowsZombies(false);
}

void
RenkuReplicantShelf::MessageReceived(BMessage* message)
{
	if (message != nullptr && message->what == B_DELETE_PROPERTY && fParent != nullptr) {
		BMessage repspec;
		for (int32 i = 0; message->FindMessage("specifiers", i, &repspec) == B_OK; ++i) {
			const char* prop = nullptr;
			if (repspec.FindString("property", &prop) == B_OK
				&& prop != nullptr && std::strcmp(prop, "Replicant") == 0) {
				int32 idx = -1;
				const char* nm = nullptr;
				if (repspec.FindInt32("index", &idx) == B_OK) {
					int32 id = -1;
					const char* outNm = nullptr;
					if (fParent->ItemInfo(idx, &outNm, &id) == B_OK)
						fParent->RemoveIcon(id);
					return;
				} else if (repspec.FindString("name", &nm) == B_OK && nm != nullptr) {
					fParent->RemoveIcon(nm);
					return;
				}
			}
		}
	}
	BShelf::MessageReceived(message);
}

bool
RenkuReplicantShelf::CanAcceptReplicantView(BRect frame, BView* view,
	BMessage* message) const
{
	if (view == nullptr || fParent == nullptr)
		return false;
	if (view->ResizingMode() != B_FOLLOW_NONE)
		view->SetResizingMode(B_FOLLOW_NONE);
	return fParent->AcceptAddon(frame, message);
}

BPoint
RenkuReplicantShelf::AdjustReplicantBy(BRect frame, BMessage* message) const
{
	BPoint pt(kHorizPadX, 2.0f);
	if (message != nullptr) {
		message->FindPoint("_pjp_loc", &pt);
		message->RemoveName("_pjp_loc");
	}
	return pt - frame.LeftTop();
}

class DeskbarProtocolFilter : public BMessageFilter {
public:
	DeskbarProtocolFilter()
		:
		BMessageFilter(B_ANY_DELIVERY, B_ANY_SOURCE)
	{
	}

	filter_result Filter(BMessage* message, BHandler** /*target*/) override
	{
		if (message == nullptr)
			return B_DISPATCH_MESSAGE;

		switch (message->what) {
			case kMsgLocation: {
				BMessage reply('rply');
				{
					std::lock_guard<std::mutex> lock(gIpcMutex);
					reply.AddInt32("location", gIpcLocation);
					reply.AddBool("expanded", gIpcExpanded);
				}
				message->SendReply(&reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgSetLocation: {
				int32 loc = 1;
				bool exp = true;
				if (message->FindInt32("location", &loc) == B_OK) {
					message->FindBool("expand", &exp);
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcLocation = loc;
						gIpcExpanded = exp;
						gIpcCommands.push_back({1, loc, static_cast<uint8_t>(exp ? 1 : 0)});
					}
					gWatcherEvents.fetch_or(kEvIpc, std::memory_order_release);
				}
				return B_SKIP_MESSAGE;
			}
			case kMsgIsExpanded: {
				BMessage reply('rply');
				{
					std::lock_guard<std::mutex> lock(gIpcMutex);
					reply.AddBool("expanded", gIpcExpanded);
				}
				message->SendReply(&reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgExpand: {
				bool exp = true;
				if (message->FindBool("expand", &exp) == B_OK) {
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcExpanded = exp;
						gIpcCommands.push_back({2, 0, static_cast<uint8_t>(exp ? 1 : 0)});
					}
					gWatcherEvents.fetch_or(kEvIpc, std::memory_order_release);
				}
				return B_SKIP_MESSAGE;
			}
			case kMsgIsAlwaysOnTop: {
				BMessage reply('rply');
				{
					std::lock_guard<std::mutex> lock(gIpcMutex);
					reply.AddBool("always on top", gIpcAlwaysOnTop);
				}
				message->SendReply(&reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgAlwaysOnTop: {
				bool val = true;
				if (message->FindBool("always on top", &val) == B_OK) {
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcAlwaysOnTop = val;
						gIpcCommands.push_back({3, 0, static_cast<uint8_t>(val ? 1 : 0)});
					}
					gWatcherEvents.fetch_or(kEvIpc, std::memory_order_release);
				}
				return B_SKIP_MESSAGE;
			}
			case kMsgIsAutoRaise: {
				BMessage reply('rply');
				{
					std::lock_guard<std::mutex> lock(gIpcMutex);
					reply.AddBool("auto raise", gIpcAutoRaise);
				}
				message->SendReply(&reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgAutoRaise: {
				bool val = false;
				if (message->FindBool("auto raise", &val) == B_OK) {
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcAutoRaise = val;
						gIpcCommands.push_back({4, 0, static_cast<uint8_t>(val ? 1 : 0)});
					}
					gWatcherEvents.fetch_or(kEvIpc, std::memory_order_release);
				}
				return B_SKIP_MESSAGE;
			}
			case kMsgIsAutoHide: {
				BMessage reply('rply');
				{
					std::lock_guard<std::mutex> lock(gIpcMutex);
					reply.AddBool("auto hide", gIpcAutoHide);
				}
				message->SendReply(&reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgAutoHide: {
				bool val = false;
				if (message->FindBool("auto hide", &val) == B_OK) {
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcAutoHide = val;
						gIpcCommands.push_back({5, 0, static_cast<uint8_t>(val ? 1 : 0)});
					}
					gWatcherEvents.fetch_or(kEvIpc, std::memory_order_release);
				}
				return B_SKIP_MESSAGE;
			}
			case kMsgAddAddOn:
			case kMsgAddView:
			case kMsgHasItem:
			case kMsgGetItemInfo:
			case kMsgCountItems:
			case kMsgMaxItemSize:
			case kMsgRemoveItem:
			case kMsgItemLocation:
			case kMsgSetSlideHidden: {
				// Forward asynchronously onto Window 0's RenkuReplicantTray so be_app
				// is never blocked while add-ons instantiate or invoke BDeskbar APIs.
				BMessenger target;
				{
					std::lock_guard<std::mutex> lock(gIpcMutex);
					target = gTrayMessenger;
				}
				if (target.IsValid()
					&& target.SendMessage(message, static_cast<BHandler*>(nullptr),
						kIpcTimeout) == B_OK) {
					return B_SKIP_MESSAGE;
				}
				if (message->IsSourceWaiting()) {
					BMessage reply(B_REPLY);
					if (message->what == kMsgMaxItemSize) {
						reply.AddFloat("width", kMaxReplicantWidth);
						reply.AddFloat("height", kMaxReplicantHeight);
					} else if (message->what == kMsgCountItems) {
						reply.AddInt32("count", 0);
					} else if (message->what == kMsgHasItem) {
						reply.AddBool("exists", false);
					} else if (message->what == kMsgAddAddOn || message->what == kMsgAddView) {
						reply.AddInt32("error", B_ERROR);
					}
					message->SendReply(&reply);
				}
				return B_SKIP_MESSAGE;
			}
			default:
				break;
		}
		return B_DISPATCH_MESSAGE;
	}
};

} // namespace

extern "C" {

struct DbTeamRaw {
	int32_t  team_id;
	uint32_t window_count;
	uint8_t  is_active;
	char     signature[160];
	char     path[512];
	char     name[128];
	char     active_window_title[256];
};

struct DbWindowRaw {
	int32_t  token;
	int32_t  team;
	uint32_t workspaces;
	uint8_t  is_active;
	uint8_t  is_minimized;
	float    frame_w;
	float    frame_h;
	char     title[256];
};

struct DbTrayStatusRaw {
	uint8_t  wifi_connected;
	uint8_t  wifi_signal;
	uint8_t  bluetooth_enabled;
	uint8_t  audio_available;
	uint8_t  audio_muted;
	float    audio_volume;
	uint8_t  battery_present;
	uint8_t  battery_percent;
	uint8_t  battery_charging;
	uint32_t unread_notifications;
	uint8_t  hour;
	uint8_t  minute;
	uint8_t  second;
	uint8_t  weekday_sun0;
	uint8_t  day;
	uint8_t  month;
	uint8_t  is_dark;
};

struct DbIpcCommandRaw {
	int32_t kind;
	int32_t value;
	uint8_t flag;
};

int32_t
renku_db_query_screen(float* out_w, float* out_h, uint8_t* out_r, uint8_t* out_g, uint8_t* out_b)
{
	BScreen screen(B_MAIN_SCREEN_ID);
	BRect sf = screen.Frame();
	if (out_w != nullptr)
		*out_w = sf.IsValid() ? (sf.Width() + 1.0f) : 1280.0f;
	if (out_h != nullptr)
		*out_h = sf.IsValid() ? (sf.Height() + 1.0f) : 800.0f;
	rgb_color bg = screen.DesktopColor();
	if (out_r != nullptr) *out_r = bg.red;
	if (out_g != nullptr) *out_g = bg.green;
	if (out_b != nullptr) *out_b = bg.blue;
	return 0;
}

int32_t
renku_db_legacy_deskbar_running(void)
{
	if (be_roster == nullptr)
		return 0;
	return be_roster->IsRunning("application/x-vnd.Be-TSKB") ? 1 : 0;
}

int32_t
renku_db_stop_existing_deskbar(void)
{
	if (be_roster == nullptr)
		return 0;

	thread_info ti;
	team_id selfTeam = -1;
	if (get_thread_info(find_thread(nullptr), &ti) == B_OK)
		selfTeam = ti.team;

	BList teams;
	be_roster->GetAppList("application/x-vnd.Be-TSKB", &teams);
	for (int32 i = 0; i < teams.CountItems(); ++i) {
		team_id team = static_cast<team_id>(reinterpret_cast<intptr_t>(teams.ItemAt(i)));
		if (team <= 0 || team == selfTeam)
			continue;
		BMessenger target(nullptr, team);
		if (target.IsValid())
			target.SendMessage(B_QUIT_REQUESTED);
	}

	// Wait up to 2s for registrar to release application/x-vnd.Be-TSKB
	for (int attempt = 0; attempt < 80; ++attempt) {
		if (!be_roster->IsRunning("application/x-vnd.Be-TSKB"))
			return 0;
		snooze(25000);
	}
	return be_roster->IsRunning("application/x-vnd.Be-TSKB") ? -1 : 0;
}

int32_t
renku_db_keep_previews(uint8_t keep)
{
	if (be_app == nullptr)
		return 0;
	return BPrivate::keep_window_previews(keep != 0) == B_OK ? 0 : -1;
}

int32_t
renku_db_list_teams(DbTeamRaw* out, int32_t max_count)
{
	if (out == nullptr || max_count <= 0 || be_roster == nullptr)
		return 0;

	thread_info ti;
	team_id selfTeam = -1;
	if (get_thread_info(find_thread(nullptr), &ti) == B_OK)
		selfTeam = ti.team;

	// Build per-team window counts & detect the frontmost active team/title
	struct TeamWinStats {
		uint32_t count = 0;
		bool active = false;
		std::string title;
	};
	std::unordered_map<team_id, TeamWinStats> winStats;

	int32 curWs = current_workspace();
	int32* tokens = nullptr;
	int32 tokenCount = 0;
	if (BPrivate::get_window_order(-1, &tokens, &tokenCount) == B_OK
		&& tokens != nullptr && tokenCount > 0) {
		bool sawActive = false;
		uint32 curMask = (curWs >= 0 && curWs < 32) ? (1u << static_cast<uint32>(curWs)) : 0xFFFFFFFFu;
		for (int32 i = 0; i < tokenCount; ++i) {
			client_window_info* info = get_window_info(tokens[i]);
			if (info == nullptr)
				continue;
			if (!is_candidate_window(info, selfTeam)) {
				free(info);
				continue;
			}
			auto& st = winStats[info->team];
			st.count++;
			bool onCurWs = (info->workspaces & curMask) != 0;
			if (!sawActive && onCurWs && !info->is_mini) {
				sawActive = true;
				st.active = true;
				st.title = info->name;
			} else if (st.title.empty()) {
				st.title = info->name;
			}
			free(info);
		}
		free(tokens);
	}

	BList teamList;
	be_roster->GetAppList(&teamList);

	int32_t written = 0;
	for (int32 i = 0; i < teamList.CountItems() && written < max_count; ++i) {
		team_id team = static_cast<team_id>(reinterpret_cast<intptr_t>(teamList.ItemAt(i)));
		if (team <= 0 || team == selfTeam)
			continue;

		app_info info;
		if (be_roster->GetRunningAppInfo(team, &info) != B_OK)
			continue;
		if ((info.flags & B_BACKGROUND_APP) != 0
			&& winStats.find(team) == winStats.end()) {
			continue;
		}

		DbTeamRaw& dst = out[written];
		std::memset(&dst, 0, sizeof(dst));
		dst.team_id = team;
		copy_str(dst.signature, sizeof(dst.signature), info.signature);
		copy_str(dst.name, sizeof(dst.name), info.ref.name);

		BEntry entry(&info.ref, true);
		BPath path;
		if (entry.InitCheck() == B_OK && entry.GetPath(&path) == B_OK)
			copy_str(dst.path, sizeof(dst.path), path.Path());

		auto it = winStats.find(team);
		if (it != winStats.end()) {
			dst.window_count = it->second.count;
			dst.is_active = it->second.active ? 1 : 0;
			copy_str(dst.active_window_title, sizeof(dst.active_window_title),
				it->second.title.c_str());
		}
		written++;
	}
	return written;
}

int32_t
renku_db_list_team_windows(const int32_t* team_ids, int32_t team_count,
	DbWindowRaw* out, int32_t max_count)
{
	if (team_ids == nullptr || team_count <= 0 || out == nullptr || max_count <= 0)
		return 0;

	thread_info ti;
	team_id selfTeam = -1;
	if (get_thread_info(find_thread(nullptr), &ti) == B_OK)
		selfTeam = ti.team;

	int32* tokens = nullptr;
	int32 tokenCount = 0;
	if (BPrivate::get_window_order(-1, &tokens, &tokenCount) != B_OK
		|| tokens == nullptr || tokenCount <= 0) {
		free(tokens);
		return 0;
	}

	int32_t written = 0;
	bool sawFront = false;
	for (int32 i = 0; i < tokenCount && written < max_count; ++i) {
		client_window_info* info = get_window_info(tokens[i]);
		if (info == nullptr)
			continue;
		if (!is_candidate_window(info, selfTeam)) {
			free(info);
			continue;
		}
		bool matches = false;
		for (int32_t t = 0; t < team_count; ++t) {
			if (info->team == team_ids[t]) {
				matches = true;
				break;
			}
		}
		if (!matches) {
			free(info);
			continue;
		}
		DbWindowRaw& dst = out[written];
		std::memset(&dst, 0, sizeof(dst));
		dst.token = info->server_token;
		dst.team = info->team;
		dst.workspaces = info->workspaces;
		dst.is_minimized = info->is_mini ? 1 : 0;
		dst.is_active = (!sawFront && !info->is_mini) ? 1 : 0;
		if (!info->is_mini)
			sawFront = true;
		dst.frame_w = static_cast<float>(info->window_right - info->window_left + 1);
		dst.frame_h = static_cast<float>(info->window_bottom - info->window_top + 1);
		copy_str(dst.title, sizeof(dst.title), info->name);
		free(info);
		written++;
	}
	free(tokens);
	return written;
}

int32_t
renku_db_capture_window_preview(int32_t token, int32_t max_w, int32_t max_h,
	uint8_t* out_bgra, int32_t out_cap, int32_t* out_w, int32_t* out_h)
{
	if (out_bgra == nullptr || out_w == nullptr || out_h == nullptr
		|| max_w < 16 || max_h < 16 || out_cap <= 0) {
		return -1;
	}
	*out_w = 0;
	*out_h = 0;

	BBitmap bmp(BRect(0, 0, static_cast<float>(max_w - 1), static_cast<float>(max_h - 1)),
		B_RGBA32);
	if (bmp.InitCheck() != B_OK)
		return -2;
	std::memset(bmp.Bits(), 0, static_cast<size_t>(bmp.BitsLength()));

	BRect used;
	status_t st = BPrivate::get_window_preview(token, &bmp,
		BPrivate::WINDOW_PREVIEW_FIT, &used);
	if (st != B_OK || !used.IsValid())
		return -3;

	int32 w = std::min<int32>(static_cast<int32>(used.Width()) + 1, max_w);
	int32 h = std::min<int32>(static_cast<int32>(used.Height()) + 1, max_h);
	if (w <= 0 || h <= 0)
		return -4;

	int64_t required = static_cast<int64_t>(w) * static_cast<int64_t>(h) * 4;
	if (required <= 0 || required > out_cap)
		return -5;

	const uint8_t* src = static_cast<const uint8_t*>(bmp.Bits());
	int32 srcStride = bmp.BytesPerRow();
	int32 dstStride = w * 4;
	int32 x0 = std::max<int32>(0, static_cast<int32>(used.left));
	int32 y0 = std::max<int32>(0, static_cast<int32>(used.top));

	for (int32 row = 0; row < h; ++row) {
		const uint8_t* s = src + (y0 + row) * srcStride + x0 * 4;
		uint8_t* d = out_bgra + row * dstStride;
		std::memcpy(d, s, static_cast<size_t>(dstStride));
		for (int32 px = 0; px < w; ++px)
			d[px * 4 + 3] = 255;
	}
	*out_w = w;
	*out_h = h;
	return 0;
}

int32_t
renku_db_focus_window(int32_t token, uint32_t workspaces)
{
	int32 curWs = current_workspace();
	uint32 curMask = (curWs >= 0 && curWs < 32) ? (1u << static_cast<uint32>(curWs)) : 0u;
	if (workspaces != 0 && (workspaces & curMask) == 0) {
		for (int32 ws = 0; ws < 32; ++ws) {
			if ((workspaces & (1u << static_cast<uint32>(ws))) != 0) {
				activate_workspace(ws);
				break;
			}
		}
	}
	do_window_action(token, B_BRING_TO_FRONT, BRect(0, 0, 0, 0), false);
	return 0;
}

int32_t
renku_db_close_window(int32_t token)
{
	client_window_info* info = get_window_info(token);
	if (info == nullptr)
		return -1;
	team_id team = info->team;
	port_id clientPort = info->client_port;
	free(info);

	if (clientPort >= 0) {
		BMessage quit(B_QUIT_REQUESTED);
		char flat[128];
		ssize_t sz = quit.FlattenedSize();
		if (sz > 0 && sz <= static_cast<ssize_t>(sizeof(flat))
			&& quit.Flatten(flat, sz) == B_OK) {
			if (write_port_etc(clientPort, B_QUIT_REQUESTED, flat, sz,
					B_RELATIVE_TIMEOUT, 200000) == B_OK) {
				return 0;
			}
		}
	}
	// Fallback: ask the owning team gently if port send didn't apply
	if (team > 0) {
		BMessenger app(nullptr, team);
		if (app.IsValid())
			app.SendMessage(B_QUIT_REQUESTED);
	}
	return 0;
}

int32_t
renku_db_quit_team(int32_t team_id_val)
{
	if (team_id_val <= 0)
		return -1;
	BMessenger target(nullptr, team_id_val);
	if (!target.IsValid())
		return -2;
	return target.SendMessage(B_QUIT_REQUESTED) == B_OK ? 0 : -3;
}

int32_t
renku_db_launch_path(const char* path)
{
	if (path == nullptr || path[0] == '\0' || be_roster == nullptr)
		return -1;
	BEntry entry(path, true);
	entry_ref ref;
	if (entry.InitCheck() != B_OK || !entry.Exists() || entry.GetRef(&ref) != B_OK)
		return -2;
	status_t st = be_roster->Launch(&ref);
	if (st != B_OK && st != B_ALREADY_RUNNING) {
		std::fprintf(stderr, "[RenkuDeskbar] launch_path(%s) failed: %s (0x%x)\n",
			path, strerror(st), static_cast<unsigned>(st));
		return static_cast<int32_t>(st);
	}
	return 0;
}

int32_t
renku_db_launch_signature(const char* sig)
{
	if (sig == nullptr || sig[0] == '\0' || be_roster == nullptr)
		return -1;
	status_t st = be_roster->Launch(sig);
	if (st != B_OK && st != B_ALREADY_RUNNING) {
		std::fprintf(stderr, "[RenkuDeskbar] launch_signature(%s) failed: %s (0x%x)\n",
			sig, strerror(st), static_cast<unsigned>(st));
		return static_cast<int32_t>(st);
	}
	return 0;
}

int32_t
renku_db_inspect_app_path(const char* path, char* out_sig, uint32_t sig_cap,
	char* out_name, uint32_t name_cap)
{
	if (path == nullptr || path[0] == '\0')
		return -1;
	BEntry entry(path, true);
	if (entry.InitCheck() != B_OK || !entry.Exists())
		return -2;
	char nameBuf[B_FILE_NAME_LENGTH] = {};
	if (entry.GetName(nameBuf) == B_OK)
		copy_str(out_name, name_cap, nameBuf);

	BFile file(&entry, B_READ_ONLY);
	if (file.InitCheck() == B_OK) {
		BAppFileInfo info(&file);
		char sigBuf[B_MIME_TYPE_LENGTH] = {};
		if (info.InitCheck() == B_OK && info.GetSignature(sigBuf) == B_OK)
			copy_str(out_sig, sig_cap, sigBuf);
	}
	return 0;
}

int32_t
renku_db_load_icon_bgra(const char* path, const char* sig, uint32_t dim, uint8_t* out_bgra)
{
	if (out_bgra == nullptr || dim < 16 || dim > 128)
		return -1;

	entry_ref ref;
	bool haveRef = false;
	if (path != nullptr && path[0] != '\0') {
		BEntry e(path, true);
		if (e.InitCheck() == B_OK && e.Exists() && e.GetRef(&ref) == B_OK)
			haveRef = true;
	}
	if (!haveRef && sig != nullptr && sig[0] != '\0' && be_roster != nullptr) {
		if (be_roster->FindApp(sig, &ref) == B_OK)
			haveRef = true;
	}
	if (!haveRef)
		return -2;

	BBitmap bmp(BRect(0, 0, static_cast<float>(dim - 1), static_cast<float>(dim - 1)),
		B_RGBA32);
	if (bmp.InitCheck() != B_OK)
		return -3;
	std::memset(bmp.Bits(), 0, static_cast<size_t>(bmp.BitsLength()));

	if (BNodeInfo::GetTrackerIcon(&ref, &bmp, static_cast<icon_size>(dim)) != B_OK)
		return -4;

	const uint8_t* src = static_cast<const uint8_t*>(bmp.Bits());
	int32 stride = bmp.BytesPerRow();
	size_t rowBytes = static_cast<size_t>(dim) * 4;
	for (uint32_t y = 0; y < dim; ++y)
		std::memcpy(out_bgra + y * rowBytes, src + y * stride, rowBytes);
	return 0;
}

int32_t
renku_db_query_local_clock(uint8_t* out_hour, uint8_t* out_minute,
	uint8_t* out_second, uint8_t* out_weekday_sun0, uint8_t* out_day,
	uint8_t* out_month, uint8_t* out_is_dark)
{
	std::time_t now = std::time(nullptr);
	std::tm lt = {};
	localtime_r(&now, &lt);
	if (out_hour != nullptr)
		*out_hour = static_cast<uint8_t>(lt.tm_hour);
	if (out_minute != nullptr)
		*out_minute = static_cast<uint8_t>(lt.tm_min);
	if (out_second != nullptr)
		*out_second = static_cast<uint8_t>(lt.tm_sec);
	if (out_weekday_sun0 != nullptr)
		*out_weekday_sun0 = static_cast<uint8_t>(lt.tm_wday);
	if (out_day != nullptr)
		*out_day = static_cast<uint8_t>(lt.tm_mday);
	if (out_month != nullptr)
		*out_month = static_cast<uint8_t>(lt.tm_mon + 1);
	if (out_is_dark != nullptr && be_app != nullptr) {
		rgb_color fg = ui_color(B_PANEL_TEXT_COLOR);
		rgb_color bg = ui_color(B_PANEL_BACKGROUND_COLOR);
		*out_is_dark = (fg.Brightness() > bg.Brightness()) ? 1 : 0;
	}
	return 0;
}

int32_t
renku_db_query_tray_status(DbTrayStatusRaw* out)
{
	if (out == nullptr)
		return -1;
	std::memset(out, 0, sizeof(*out));
	out->audio_volume = 0.65f;

	// Local date & time
	std::time_t now = std::time(nullptr);
	std::tm lt = {};
	localtime_r(&now, &lt);
	out->hour = static_cast<uint8_t>(lt.tm_hour);
	out->minute = static_cast<uint8_t>(lt.tm_min);
	out->second = static_cast<uint8_t>(lt.tm_sec);
	out->weekday_sun0 = static_cast<uint8_t>(lt.tm_wday);
	out->day = static_cast<uint8_t>(lt.tm_mday);
	out->month = static_cast<uint8_t>(lt.tm_mon + 1);

	// Theme polarity
	if (be_app != nullptr) {
		rgb_color fg = ui_color(B_PANEL_TEXT_COLOR);
		rgb_color bg = ui_color(B_PANEL_BACKGROUND_COLOR);
		out->is_dark = (fg.Brightness() > bg.Brightness()) ? 1 : 0;
	}

	// Wi-Fi / Network via BNetworkRoster + BNetworkDevice
	{
		BNetworkRoster& roster = BNetworkRoster::Default();
		BNetworkInterface iface;
		uint32 cookie = 0;
		while (roster.GetNextInterface(&cookie, iface) == B_OK) {
			uint32 flags = iface.Flags();
			if ((flags & IFF_LOOPBACK) != 0)
				continue;
			const char* ifName = iface.Name();
			if (ifName == nullptr || ifName[0] == '\0')
				continue;
			BNetworkDevice device(ifName);
			if (!device.IsWireless())
				continue;
			if ((flags & (IFF_UP | IFF_LINK)) == (IFF_UP | IFF_LINK)) {
				out->wifi_connected = 1;
				uint32 ac = 0;
				wireless_network net = {};
				if (device.GetNextAssociatedNetwork(ac, net) == B_OK && net.signal_strength > 0) {
					out->wifi_signal = std::min<uint8_t>(net.signal_strength, 100);
				} else {
					out->wifi_signal = 75;
				}
				break;
			}
		}
	}

	// Bluetooth
	if (be_roster != nullptr)
		out->bluetooth_enabled = be_roster->IsRunning(kBluetoothServerSig) ? 1 : 0;

	// Audio master volume & mute
	{
		status_t err = B_OK;
		BMediaRoster* mr = BMediaRoster::Roster(&err);
		if (mr != nullptr && err == B_OK) {
			media_node mixer;
			if (mr->GetAudioMixer(&mixer) == B_OK) {
				BParameterWeb* web = nullptr;
				if (mr->GetParameterWebFor(mixer, &web) == B_OK && web != nullptr) {
					out->audio_available = 1;
					BContinuousParameter* gain = nullptr;
					BParameter* mute = nullptr;
					for (int32 i = 0; i < 256; ++i) {
						BParameter* p = web->ParameterAt(i);
						if (p == nullptr) break;
						const char* k = p->Kind();
						if (k == nullptr) continue;
						if (mute == nullptr && std::strcmp(k, B_MUTE) == 0)
							mute = p;
						if (gain == nullptr && std::strcmp(k, B_MASTER_GAIN) == 0)
							gain = dynamic_cast<BContinuousParameter*>(p);
					}
					if (mute != nullptr) {
						int32 m = 0;
						size_t sz = sizeof(m);
						bigtime_t when = 0;
						if (mute->GetValue(&m, &sz, &when) == B_OK)
							out->audio_muted = (m != 0) ? 1 : 0;
					}
					if (gain != nullptr) {
						float vals[8] = {};
						size_t sz = sizeof(vals);
						bigtime_t when = 0;
						if (gain->GetValue(vals, &sz, &when) == B_OK) {
							float mn = gain->MinValue();
							float mx = gain->MaxValue();
							if (mx > mn)
								out->audio_volume = std::clamp((vals[0] - mn) / (mx - mn), 0.0f, 1.0f);
						}
					}
					delete web;
				}
				mr->ReleaseNode(mixer);
			}
		}
	}

	// ACPI Battery
	{
		BDirectory dir("/dev/power/acpi_battery");
		BEntry entry;
		if (dir.InitCheck() == B_OK && dir.GetNextEntry(&entry) == B_OK) {
			BPath path;
			if (entry.GetPath(&path) == B_OK) {
				int fd = open(path.Path(), O_RDONLY);
				if (fd >= 0) {
					AcpiBatteryInfo info = {};
					AcpiExtendedBatteryInfo ext = {};
					if (ioctl(fd, kIoctlGetBatteryInfo, &info, sizeof(info)) == 0
						&& ioctl(fd, kIoctlGetExtendedBatteryInfo, &ext, sizeof(ext)) == 0
						&& ext.last_full_charge > 0
						&& ext.last_full_charge != 0xffffffffU
						&& info.capacity != 0xffffffffU) {
						uint64_t pct = (static_cast<uint64_t>(info.capacity) * 100ULL)
							/ static_cast<uint64_t>(ext.last_full_charge);
						out->battery_present = 1;
						out->battery_percent = static_cast<uint8_t>(std::min<uint64_t>(pct, 100ULL));
						bool acOnline = false;
						if (read_acpi_ac_online(&acOnline)) {
							out->battery_charging = (acOnline
								&& (info.state & kBatteryDischarging) == 0) ? 1 : 0;
						} else {
							out->battery_charging = (info.state & kBatteryCharging) != 0 ? 1 : 0;
						}
					}
					close(fd);
				}
			}
		}
	}

	// Unread notification count from notification_server
	{
		BMessenger server(kNotificationServerSig);
		if (server.IsValid()) {
			BMessage req(kNotifGetHistory);
			BMessage reply;
			if (server.SendMessage(&req, &reply, kIpcTimeout, kIpcTimeout) == B_OK) {
				int32 unread = 0;
				if (reply.FindInt32("unread_count", &unread) == B_OK && unread >= 0) {
					out->unread_notifications = static_cast<uint32_t>(unread);
				} else {
					type_code tc = 0;
					int32 cnt = 0;
					if (reply.GetInfo("entry", &tc, &cnt) == B_OK && cnt > 0)
						out->unread_notifications = static_cast<uint32_t>(cnt);
				}
			}
		}
	}

	return 0;
}

int32_t
renku_db_watcher_start(void)
{
	std::lock_guard<std::mutex> guard(gWatcherMutex);
	if (gWatcherLooper != nullptr)
		return 0;

	auto* looper = new (std::nothrow) DeskbarWatcherLooper();
	if (looper == nullptr)
		return -1;
	if (looper->Run() < 0) {
		delete looper;
		return -2;
	}
	BMessenger target(nullptr, looper);

	if (be_roster != nullptr) {
		be_roster->StartWatching(target,
			B_REQUEST_LAUNCHED | B_REQUEST_QUIT | B_REQUEST_ACTIVATED);
	}

	gWatcherLooper = looper;
	return 0;
}

uint32_t
renku_db_watcher_take_events(void)
{
	return gWatcherEvents.exchange(0, std::memory_order_acq_rel);
}

int32_t
renku_db_watcher_stop(void)
{
	std::lock_guard<std::mutex> guard(gWatcherMutex);
	if (gWatcherLooper != nullptr) {
		BMessenger target(nullptr, gWatcherLooper);
		if (be_roster != nullptr)
			be_roster->StopWatching(target);
		if (gWatcherLooper->Lock())
			gWatcherLooper->Quit();
		gWatcherLooper = nullptr;
	}
	return 0;
}

int32_t
renku_db_ipc_install(int32_t initial_location, uint8_t expanded, uint8_t always_on_top)
{
	if (be_app == nullptr)
		return -1;
	{
		std::lock_guard<std::mutex> lock(gIpcMutex);
		gIpcLocation = initial_location;
		gIpcExpanded = (expanded != 0);
		gIpcAlwaysOnTop = (always_on_top != 0);
	}
	if (be_app->Lock()) {
		if (gDeskbarFilter == nullptr) {
			gDeskbarFilter = new (std::nothrow) DeskbarProtocolFilter();
			if (gDeskbarFilter != nullptr)
				be_app->AddCommonFilter(gDeskbarFilter);
		}
		be_app->Unlock();
	}
	return 0;
}

void
renku_db_ipc_update_state(int32_t location, uint8_t expanded, uint8_t always_on_top)
{
	std::lock_guard<std::mutex> lock(gIpcMutex);
	gIpcLocation = location;
	gIpcExpanded = (expanded != 0);
	gIpcAlwaysOnTop = (always_on_top != 0);
}

int32_t
renku_db_ipc_poll_command(DbIpcCommandRaw* out)
{
	if (out == nullptr)
		return 0;
	std::lock_guard<std::mutex> lock(gIpcMutex);
	if (gIpcCommands.empty())
		return 0;
	auto cmd = gIpcCommands.front();
	gIpcCommands.pop_front();
	out->kind = cmd.kind;
	out->value = cmd.value;
	out->flag = cmd.flag;
	return 1;
}

int32_t
renku_db_replicant_tray_init(float x, float y, float w, float h,
	uint32_t bg_rgb, uint32_t fg_rgb, uint8_t vertical_wrap,
	uint8_t persist_settings)
{
	if (be_app == nullptr)
		return -1;

	BWindow* deskbarWindow = nullptr;
	if (be_app->Lock()) {
		int32 count = be_app->CountWindows();
		for (int32 i = 0; i < count; ++i) {
			BWindow* win = be_app->WindowAt(i);
			if (win != nullptr && win->Title() != nullptr
				&& std::strcmp(win->Title(), "Deskbar") == 0) {
				deskbarWindow = win;
				break;
			}
		}
		if (deskbarWindow == nullptr && count > 0)
			deskbarWindow = be_app->WindowAt(0);
		be_app->Unlock();
	}
	if (deskbarWindow == nullptr)
		return -2;

	if (!deskbarWindow->Lock())
		return -3;

	BView* existing = deskbarWindow->FindView("Status");
	if (existing != nullptr) {
		deskbarWindow->Unlock();
		return 0;
	}

	BView* surface = deskbarWindow->FindView("renku_gpui_surface");
	if (surface == nullptr)
		surface = deskbarWindow->ChildAt(0);
	if (surface == nullptr) {
		deskbarWindow->Unlock();
		return -4;
	}

	float initW = std::max(1.0f, w);
	float initH = std::max(1.0f, h);
	BRect frame(x, y, x + initW - 1.0f, y + initH - 1.0f);
	auto* tray = new (std::nothrow) RenkuReplicantTray(frame,
		rgb_from_hex(bg_rgb), rgb_from_hex(fg_rgb),
		vertical_wrap != 0, persist_settings != 0);
	if (tray == nullptr) {
		deskbarWindow->Unlock();
		return -5;
	}

	// Start hidden until saved replicants finish loading and Rust places the exact frame
	tray->Hide();
	surface->AddChild(tray);
	deskbarWindow->Unlock();
	return 0;
}

void
renku_db_replicant_tray_configure(float x, float y, float w, float h,
	uint8_t visible, uint32_t bg_rgb, uint32_t fg_rgb, uint8_t vertical_wrap)
{
	BMessenger target;
	{
		std::lock_guard<std::mutex> lock(gIpcMutex);
		target = gTrayMessenger;
	}
	if (!target.IsValid())
		return;

	BMessage msg(kMsgTrayConfigure);
	msg.AddFloat("x", x);
	msg.AddFloat("y", y);
	msg.AddFloat("w", w);
	msg.AddFloat("h", h);
	msg.AddBool("visible", visible != 0);
	msg.AddUInt32("bg_rgb", bg_rgb);
	msg.AddUInt32("fg_rgb", fg_rgb);
	msg.AddBool("vertical_wrap", vertical_wrap != 0);
	target.SendMessage(&msg, static_cast<BHandler*>(nullptr), kIpcTimeout);
}

void
renku_db_replicant_tray_metrics(uint32_t* out_count, float* out_w, float* out_h)
{
	std::lock_guard<std::mutex> lock(gTrayMetricsMutex);
	if (out_count != nullptr)
		*out_count = gTrayCount;
	if (out_w != nullptr)
		*out_w = gTrayContentW;
	if (out_h != nullptr)
		*out_h = gTrayContentH;
}

void
renku_db_check_slide_hide_watchdog(void)
{
	bigtime_t deadline = gSlideHideDeadlineUs.load(std::memory_order_acquire);
	if (deadline <= 0 || system_time() < deadline)
		return;
	if (!gSlideHideDeadlineUs.compare_exchange_strong(deadline, 0,
			std::memory_order_acq_rel)) {
		return;
	}
	BMessenger target;
	{
		std::lock_guard<std::mutex> lock(gIpcMutex);
		target = gTrayMessenger;
	}
	if (target.IsValid()) {
		BMessage restore(kMsgSetSlideHidden);
		restore.AddBool("hidden", false);
		target.SendMessage(&restore, static_cast<BHandler*>(nullptr), kIpcTimeout);
	}
}

int32_t
renku_db_system_power(int32_t reboot)
{
	// Native registrar shutdown/reboot request (no fork())
	BMessenger registrar("application/x-vnd.Be-ROST");
	if (!registrar.IsValid())
		return -1;
	BMessage msg(reboot != 0 ? 'rbot' : 'shdn');
	msg.AddBool("reboot", reboot != 0);
	msg.AddBool("confirm", false);
	msg.AddBool("sync", false);
	return registrar.SendMessage(&msg) == B_OK ? 0 : -2;
}

} // extern "C"
