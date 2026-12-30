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
#include <DataIO.h>
#include <Deskbar.h>
#include <Directory.h>
#include <Entry.h>
#include <File.h>
#include <FindDirectory.h>
#include <InterfaceDefs.h>
#include <Looper.h>
#include <Message.h>
#include <MessageFilter.h>
#include <Messenger.h>
#include <Node.h>
#include <NodeInfo.h>
#include <NodeMonitor.h>
#include <OS.h>
#include <Path.h>
#include <Rect.h>
#include <Roster.h>
#include <Screen.h>
#include <Shelf.h>
#include <String.h>
#include <SupportDefs.h>
#include <View.h>
#include <Window.h>

#include <kernel/fs_attr.h>
#include <kernel/image.h>
#include <cerrno>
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
#include <mutex>
#include <new>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <vector>

#include "team_icon_store.h"

// Matches Haiku headers/private/app/MessengerPrivate.h (libbe.so exports _SetTo)
class BMessenger::Private {
public:
	explicit Private(BMessenger& messenger)
		:
		fMessenger(&messenger)
	{
	}

	void SetTo(team_id team, port_id port, int32 token)
	{
		fMessenger->_SetTo(team, port, token);
	}

private:
	BMessenger* fMessenger;
};

// Matches Haiku headers/private/app/RosterPrivate.h (libbe.so exports _ShutDown)
class BRoster::Private {
public:
	explicit Private(BRoster& roster)
		:
		fRoster(&roster)
	{
	}

	status_t ShutDown(bool reboot, bool confirm, bool synchronous)
	{
		return fRoster->_ShutDown(reboot, confirm, synchronous);
	}

private:
	BRoster* fRoster;
};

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
extern int32* get_token_list(team_id app, int32* count);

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

static const bigtime_t kIpcTimeout = 250000;

static void
send_reply_bounded(BMessage* message, BMessage* reply)
{
	if (message != nullptr && reply != nullptr && message->IsSourceWaiting()) {
		message->SendReply(reply, static_cast<BHandler*>(nullptr), kIpcTimeout);
	}
}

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
// Classic Deskbar preferences launcher message (src/apps/deskbar/PreferencesWindow.h)
static const uint32 kMsgConfigShow = 'PrSh';

// Internal messages dispatched asynchronously onto Window 0's RenkuReplicantTray
static const uint32 kMsgLoadSavedReplicants = 'rldr';
static const uint32 kMsgTrayConfigure = 'rtcf';
static const uint32 kMsgRaiseDeskbar = 'Rrse';
static const uint32 kMsgMoveDeskbar = 'Rmov';
// Live settings & pinned-app reload broadcast from RenkuDeskbar Preferences
static const uint32 kMsgReloadSettings = 'Rcfg';
// Temporary Deskbar visibility toggle during workspace slide transitions
static const uint32 kMsgSetSlideHidden = 'RShd';
static constexpr bigtime_t kSlideHideWatchdogUs = 2500000LL;

// Layout constants mirrored 1-for-1 in src/replicants.rs
static constexpr float kMaxReplicantWidth = 129.0f;
static constexpr float kMaxReplicantHeight = 20.0f;
static constexpr float kAcceptMaxHeight = 26.0f;
static constexpr int32 kMaxReplicants = 64;
static constexpr int32 kMaxPreviewDim = 2048;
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
static constexpr uint32_t kEvIpc        = 1u << 4;
static constexpr uint32_t kEvReplicants    = 1u << 5;
static constexpr uint32_t kEvTrayClick     = 1u << 6;
static constexpr uint32_t kEvScreenChanged = 1u << 7;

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
	int64_t w = static_cast<int64_t>(info->window_right)
		- static_cast<int64_t>(info->window_left);
	int64_t h = static_cast<int64_t>(info->window_bottom)
		- static_cast<int64_t>(info->window_top);
	if (w < 40 || h < 30)
		return false;
	// Exclude Tracker's full-screen Desktop window
	if (info->tab_height <= 0.0f && info->border_size <= 0.0f
		&& std::strcmp(info->name, "Desktop") == 0) {
		return false;
	}
	return true;
}

// Event-driven watcher looper
static std::mutex gWatcherMutex;
static std::atomic<uint32_t> gWatcherEvents{0};
static BLooper* gWatcherLooper = nullptr;
static std::mutex gTeamIconMutex;
static renku_deskbar::TeamIconStore gTeamIconStore;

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
			case B_SOME_APP_QUIT: {
				int32 quitTeam = -1;
				if (message->FindInt32("be:team", &quitTeam) == B_OK && quitTeam > 0) {
					std::lock_guard<std::mutex> lock(gTeamIconMutex);
					gTeamIconStore.clear(quitTeam);
				}
				gWatcherEvents.fetch_or(kEvApps, std::memory_order_release);
				return;
			}
			case B_SOME_APP_LAUNCHED:
			case B_SOME_APP_ACTIVATED:
				gWatcherEvents.fetch_or(kEvApps, std::memory_order_release);
				return;
			default:
				BLooper::MessageReceived(message);
				break;
		}
	}
};

// BDeskbar IPC protocol state & native Haiku BShelf replicant tray
struct DeskbarIpcCommand {
	int32_t kind;   // 1=SetLocation, 2=Expand, 3=AlwaysOnTop, 4=AutoRaise, 5=AutoHide, 6=ReloadSettings, 7=ShowPreferences
	int32_t value;
	uint8_t flag;
};
static constexpr int kIpcCommandSlots = 7;

struct TrayConfigureState {
	float x = 0.0f;
	float y = 0.0f;
	float w = 0.0f;
	float h = 0.0f;
	bool visible = false;
	uint32_t bgRgb = 0;
	uint32_t fgRgb = 0;
	bool verticalWrap = false;
	bool valid = false;
};

static std::mutex gIpcMutex;
static int32_t gIpcLocation = 1; // B_DESKBAR_BOTTOM
static bool gIpcExpanded = true;
static bool gIpcAlwaysOnTop = true;
static bool gIpcAutoRaise = false;
static bool gIpcAutoHide = false;
// Coalesced O(1) latest-value slots per command kind (1..=kIpcCommandSlots) to prevent queue DoS
static bool gIpcPendingMask[kIpcCommandSlots] = {};
static DeskbarIpcCommand gIpcPendingSlots[kIpcCommandSlots] = {};
static BMessageFilter* gDeskbarFilter = nullptr;
static BMessenger gTrayMessenger;
static BMessenger gPopoverMessenger;

static std::mutex gTrayMetricsMutex;
static uint32_t gTrayCount = 0;
static float gTrayContentW = 0.0f;
static float gTrayContentH = 0.0f;
static TrayConfigureState gPendingTrayConfig;

// Single-mutex slide-hide generation & deadline prevents split-atomic ABA races (DB-M3)
static std::mutex gSlideHideMutex;
static uint64_t gSlideHideGen = 0;
static bigtime_t gSlideHideDeadlineUs = 0;
static std::atomic<uint64_t> gTmpSaveSeq{1};

static void
queue_ipc_command_locked(int32_t kind, int32_t value, uint8_t flag)
{
	if (kind < 1 || kind > kIpcCommandSlots)
		return;
	int idx = kind - 1;
	gIpcPendingSlots[idx] = {kind, value, flag};
	gIpcPendingMask[idx] = true;
}

static bool
ensure_private_dir(const char* dirPath)
{
	if (dirPath == nullptr || dirPath[0] == '\0')
		return false;
	struct stat st = {};
	if (lstat(dirPath, &st) == 0)
		return S_ISDIR(st.st_mode);
	return mkdir(dirPath, 0700) == 0 || errno == EEXIST;
}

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
	void ReplicantDeleted(int32 index, const BMessage* archive,
		const BView* replicant) override;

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
		fAddOnsInitialized(false),
		fHiddenBySlide(false),
		fDeletingInProgress(false),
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
		if (message == nullptr || ReplicantCount() >= kMaxReplicants)
			return false;
		if (!std::isfinite(replicantFrame.left)
			|| !std::isfinite(replicantFrame.top)
			|| !std::isfinite(replicantFrame.right)
			|| !std::isfinite(replicantFrame.bottom)) {
			return false;
		}
		float w = replicantFrame.Width() + 1.0f;
		float h = replicantFrame.Height() + 1.0f;
		if (w < 1.0f || w > kMaxReplicantWidth || h < 1.0f || h > kAcceptMaxHeight)
			return false;
		message->RemoveName("_pjp_loc");
		message->AddPoint("_pjp_loc", BPoint(kHorizPadX, 2.0f));
		return true;
	}

	void OnExternalReplicantDeleted()
	{
		if (fDeletingInProgress || fShelf == nullptr)
			return;
		// Purge any fItems records whose replicant ID no longer exists in fShelf
		std::vector<int32> staleIds;
		for (const auto& rec : fItems) {
			if (fShelf->IndexOf(static_cast<uint32>(rec.id)) < 0)
				staleIds.push_back(rec.id);
		}
		for (int32 id : staleIds)
			_RemoveRecord(id);
		RealignReplicants();
		_PublishMetrics(true);
		Invalidate();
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

	bool RemoveIcon(int32 target, bool byIndex = false)
	{
		if (target < 0 || fShelf == nullptr)
			return false;
		int32 index = -1;
		int32 id = -1;
		BView* view = _ViewAt(&index, &id, target, byIndex);
		if (view != nullptr && index >= 0) {
			fDeletingInProgress = true;
			_RemoveRecord(id);
			fShelf->DeleteReplicant(index);
			fDeletingInProgress = false;
			RealignReplicants();
			_PublishMetrics(true);
			Invalidate();
			return true;
		}
		return false;
	}

	bool RemoveIcon(const char* name)
	{
		if (name == nullptr || name[0] == '\0' || fShelf == nullptr)
			return false;
		int32 index = -1;
		int32 id = -1;
		BView* view = _ViewAt(&index, &id, name);
		if (view != nullptr && index >= 0) {
			fDeletingInProgress = true;
			_RemoveRecord(id);
			fShelf->DeleteReplicant(index);
			fDeletingInProgress = false;
			RealignReplicants();
			_PublishMetrics(true);
			Invalidate();
			return true;
		}
		return false;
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
				if (!fAddOnsInitialized) {
					fAddOnsInitialized = true;
					_InitAddOnSupport();
				}
				return;

			case kMsgTrayConfigure:
				_ApplyPendingConfigure();
				return;

			case kMsgRaiseDeskbar: {
				bool alwaysOnTop = true;
				{
					std::lock_guard<std::mutex> lock(gIpcMutex);
					alwaysOnTop = gIpcAlwaysOnTop;
				}
				if (!alwaysOnTop) {
					if (BWindow* win = Window()) {
						// Match Haiku TBarView::RaiseDeskbar(true): briefly elevate
						// feel to bring Deskbar above normal windows without stealing focus.
						if (win->Feel() == B_NORMAL_WINDOW_FEEL) {
							win->SetFeel(B_FLOATING_ALL_WINDOW_FEEL);
							win->SetFeel(B_NORMAL_WINDOW_FEEL);
						}
					}
				}
				return;
			}

			case kMsgMoveDeskbar: {
				float x = 0.0f;
				float y = 0.0f;
				if (message->FindFloat("x", &x) == B_OK
					&& message->FindFloat("y", &y) == B_OK
					&& std::isfinite(x) && std::isfinite(y)) {
					if (BWindow* win = Window()) {
						BScreen screen(win);
						BRect sf = screen.Frame();
						BRect wf = win->Frame();
						if (sf.IsValid()) {
							float w = std::max(1.0f, wf.Width() + 1.0f);
							float h = std::max(1.0f, wf.Height() + 1.0f);
							// Allow sliding off-edge for Auto-Hide while keeping >= 1px visible.
							float minX = sf.left - w + 1.0f;
							float maxX = std::max(minX, sf.right);
							float minY = sf.top - h + 1.0f;
							float maxY = std::max(minY, sf.bottom);
							x = std::clamp(x, minX, maxX);
							y = std::clamp(y, minY, maxY);
						}
						win->MoveTo(x, y);
					}
				}
				return;
			}

			case kMsgSetSlideHidden: {
				bool hidden = false;
				message->FindBool("hidden", &hidden);
				uint64_t expectedGen = 0;
				bool hasExpectedGen = (message->FindUInt64("watchdog_gen", &expectedGen) == B_OK);
				if (Window() != nullptr) {
					if (hidden) {
						{
							std::lock_guard<std::mutex> lock(gSlideHideMutex);
							++gSlideHideGen;
							gSlideHideDeadlineUs = system_time() + kSlideHideWatchdogUs;
						}
						gWatcherEvents.fetch_or(kEvTrayClick, std::memory_order_release);
						if (!Window()->IsHidden()) {
							fHiddenBySlide = true;
							Window()->Hide();
							Window()->Sync();
						}
					} else {
						bool shouldRestore = false;
						{
							std::lock_guard<std::mutex> lock(gSlideHideMutex);
							if (!hasExpectedGen || expectedGen == gSlideHideGen) {
								gSlideHideDeadlineUs = 0;
								shouldRestore = true;
							}
						}
						if (shouldRestore && fHiddenBySlide) {
							fHiddenBySlide = false;
							if (Window()->IsHidden()) {
								Window()->Show();
								Window()->Sync();
							}
						}
					}
				}
				BMessage reply(B_REPLY);
				reply.AddInt32("error", B_OK);
				send_reply_bounded(message, &reply);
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
					if (entry.InitCheck() == B_OK && entry.Exists() && entry.IsFile())
						err = _LoadAddOn(&entry, &id, true);
					else
						err = B_ENTRY_NOT_FOUND;
				}
				BMessage reply(B_REPLY);
				if (err == B_OK)
					reply.AddInt32("id", id);
				reply.AddInt32("error", err);
				send_reply_bounded(message, &reply);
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
				BMessage reply(B_REPLY);
				if (err == B_OK)
					reply.AddInt32("id", id);
				reply.AddInt32("error", err);
				send_reply_bounded(message, &reply);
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
				BMessage reply(B_REPLY);
				reply.AddBool("exists", exists);
				send_reply_bounded(message, &reply);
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
				send_reply_bounded(message, &reply);
				return;
			}

			case kMsgCountItems: {
				BMessage reply(B_REPLY);
				reply.AddInt32("count", ReplicantCount());
				send_reply_bounded(message, &reply);
				return;
			}

			case kMsgMaxItemSize: {
				BMessage reply(B_REPLY);
				reply.AddFloat("width", kMaxReplicantWidth);
				reply.AddFloat("height", kMaxReplicantHeight);
				send_reply_bounded(message, &reply);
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
				send_reply_bounded(message, &reply);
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

	void _ApplyPendingConfigure()
	{
		TrayConfigureState cfg;
		{
			std::lock_guard<std::mutex> lock(gTrayMetricsMutex);
			if (!gPendingTrayConfig.valid)
				return;
			cfg = gPendingTrayConfig;
		}
		if (!std::isfinite(cfg.x) || !std::isfinite(cfg.y)
			|| !std::isfinite(cfg.w) || !std::isfinite(cfg.h)) {
			return;
		}

		rgb_color nextBg = rgb_from_hex(cfg.bgRgb);
		rgb_color nextFg = rgb_from_hex(cfg.fgRgb);
		bool themeChanged = (nextBg != fBarBg || nextFg != fBarFg);
		fBarBg = nextBg;
		fBarFg = nextFg;

		bool wrapChanged = (cfg.verticalWrap != fVerticalWrap);
		float nextWrapW = cfg.verticalWrap ? std::clamp(cfg.w, 64.0f, 4096.0f) : fWrapWidth;
		if (cfg.verticalWrap && std::fabs(nextWrapW - fWrapWidth) >= 1.0f) {
			fWrapWidth = nextWrapW;
			wrapChanged = true;
		}
		fVerticalWrap = cfg.verticalWrap;

		if (cfg.visible && cfg.w >= 1.0f && cfg.h >= 1.0f) {
			BRect cur = Frame();
			float targetW = std::clamp(cfg.w - 1.0f, 0.0f, 4096.0f);
			float targetH = std::clamp(cfg.h - 1.0f, 0.0f, 4096.0f);
			if (std::fabs(cur.left - cfg.x) >= 0.5f || std::fabs(cur.top - cfg.y) >= 0.5f)
				MoveTo(cfg.x, cfg.y);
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
		} else if (cfg.visible) {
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
		if (createDir && !ensure_private_dir(outPath->Path()))
			return false;
		if (outPath->Append(kReplicantSettingsDir) != B_OK)
			return false;
		if (createDir && !ensure_private_dir(outPath->Path()))
			return false;
		return outPath->Append(kReplicantSettingsFile) == B_OK;
	}

	void _SaveSettings()
	{
		if (!fPersistSettings)
			return;
		BPath path;
		if (!_SettingsPath(&path, true))
			return;

		BMallocIO buf;
		if (fAddOnSettings.Flatten(&buf) != B_OK || buf.Buffer() == nullptr)
			return;

		const uint8_t* bytes = static_cast<const uint8_t*>(buf.Buffer());
		size_t total = buf.BufferLength();

		BString tmpPath;
		int fd = -1;
		for (int attempt = 0; attempt < 16; ++attempt) {
			uint64_t seq = gTmpSaveSeq.fetch_add(1, std::memory_order_relaxed);
			tmpPath.SetToFormat("%s.tmp.%d.%llu", path.Path(),
				static_cast<int>(getpid()),
				static_cast<unsigned long long>(seq));
			fd = open(tmpPath.String(),
				O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
			if (fd >= 0)
				break;
			if (errno != EEXIST)
				return;
		}
		if (fd < 0)
			return;

		size_t written = 0;
		bool ok = true;
		while (written < total) {
			ssize_t n = write(fd, bytes + written, total - written);
			if (n < 0) {
				if (errno == EINTR)
					continue;
				ok = false;
				break;
			}
			written += static_cast<size_t>(n);
		}
		if (ok && fsync(fd) != 0)
			ok = false;
		if (close(fd) != 0)
			ok = false;

		struct stat targetSt = {};
		if (ok && lstat(path.Path(), &targetSt) == 0 && S_ISLNK(targetSt.st_mode))
			ok = false;

		if (!ok || rename(tmpPath.String(), path.Path()) != 0)
			unlink(tmpPath.String());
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
		if (!entry->IsFile())
			return B_BAD_VALUE;
		if (ReplicantCount() >= kMaxReplicants)
			return B_NO_MEMORY;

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
			unload_add_on(image);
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
		if (ReplicantCount() >= kMaxReplicants)
			return B_NO_MEMORY;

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

		int32 idx = fShelf->IndexOf(archive);
		if (idx < 0)
			idx = fShelf->CountReplicants() - 1;
		BView* view = nullptr;
		uint32 uid = 0;
		fShelf->ReplicantAt(idx, &view, &uid, nullptr);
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
				int32 removeId = -1;
				for (auto& item : fItems) {
					if (item.nodeRef == nodeRef) {
						if (be_roster != nullptr && be_roster->IsRunning(&item.entryRef))
							return;
						removeId = item.id;
						break;
					}
				}
				if (removeId >= 0)
					RemoveIcon(removeId);
			}
		} else if (opcode == B_ENTRY_MOVED) {
			node_ref nodeRef = {};
			ino_t toDir = 0;
			const char* newName = nullptr;
			if (message->FindInt32("device", &nodeRef.device) == B_OK
				&& message->FindInt64("node", &nodeRef.node) == B_OK
				&& message->FindInt64("to directory", &toDir) == B_OK
				&& message->FindString("name", &newName) == B_OK
				&& newName != nullptr) {
				for (auto& item : fItems) {
					if (item.nodeRef == nodeRef) {
						entry_ref movedRef(nodeRef.device, toDir, newName);
						BPath newPath(&movedRef);
						if (newPath.InitCheck() == B_OK) {
							if (fPersistSettings && !item.path.empty()) {
								BString stored;
								for (int32 i = 0;
									fAddOnSettings.FindString(kReplicantPathField, i, &stored)
										== B_OK;
									++i) {
									if (stored == item.path.c_str()) {
										fAddOnSettings.ReplaceString(
											kReplicantPathField, i, newPath.Path());
										_SaveSettings();
										break;
									}
								}
							}
							item.entryRef = movedRef;
							item.path = newPath.Path();
						}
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
	bool fAddOnsInitialized;
	bool fHiddenBySlide;
	bool fDeletingInProgress;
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
RenkuReplicantShelf::ReplicantDeleted(int32 /*index*/,
	const BMessage* /*archive*/, const BView* /*replicant*/)
{
	if (fParent != nullptr)
		fParent->OnExternalReplicantDeleted();
}

void
RenkuReplicantShelf::MessageReceived(BMessage* message)
{
	if (message == nullptr)
		return;
	// Guard against upstream Shelf.cpp B_CREATE_PROPERTY stack-UAF path
	if (message->what == B_CREATE_PROPERTY) {
		BMessage reply(B_REPLY);
		reply.AddInt32("error", B_NOT_ALLOWED);
		send_reply_bounded(message, &reply);
		return;
	}
	if (message->what == B_DELETE_PROPERTY && fParent != nullptr) {
		BMessage repspec;
		for (int32 i = 0; message->FindMessage("specifiers", i, &repspec) == B_OK; ++i) {
			const char* prop = nullptr;
			if (repspec.FindString("property", &prop) == B_OK
				&& prop != nullptr && std::strcmp(prop, "Replicant") == 0) {
				status_t err = B_NAME_NOT_FOUND;
				int32 idx = -1;
				int32 id = -1;
				const char* nm = nullptr;
				if (repspec.what == B_INDEX_SPECIFIER
					&& repspec.FindInt32("index", &idx) == B_OK) {
					const char* outNm = nullptr;
					if (fParent->ItemInfo(idx, &outNm, &id) == B_OK
						&& fParent->RemoveIcon(id)) {
						err = B_OK;
					} else {
						err = B_BAD_INDEX;
					}
				} else if (repspec.what == B_REVERSE_INDEX_SPECIFIER
					&& repspec.FindInt32("index", &idx) == B_OK) {
					int32 count = fParent->ReplicantCount();
					int32 revIdx = count - idx;
					const char* outNm = nullptr;
					if (revIdx >= 0 && revIdx < count
						&& fParent->ItemInfo(revIdx, &outNm, &id) == B_OK
						&& fParent->RemoveIcon(id)) {
						err = B_OK;
					} else {
						err = B_BAD_INDEX;
					}
				} else if (repspec.what == B_ID_SPECIFIER
					&& repspec.FindInt32("id", &id) == B_OK) {
					if (fParent->RemoveIcon(id))
						err = B_OK;
				} else if (repspec.what == B_NAME_SPECIFIER
					&& repspec.FindString("name", &nm) == B_OK && nm != nullptr) {
					if (fParent->RemoveIcon(nm))
						err = B_OK;
				} else {
					err = B_BAD_SCRIPT_SYNTAX;
				}
				BMessage reply(B_REPLY);
				reply.AddInt32("error", err);
				send_reply_bounded(message, &reply);
				return;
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
				send_reply_bounded(message, &reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgSetLocation: {
				int32 loc = 1;
				bool exp = true;
				if (message->FindInt32("location", &loc) == B_OK && loc >= 0 && loc <= 5) {
					message->FindBool("expand", &exp);
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcLocation = loc;
						gIpcExpanded = exp;
						queue_ipc_command_locked(1, loc, static_cast<uint8_t>(exp ? 1 : 0));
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
				send_reply_bounded(message, &reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgExpand: {
				bool exp = true;
				if (message->FindBool("expand", &exp) == B_OK) {
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcExpanded = exp;
						queue_ipc_command_locked(2, 0, static_cast<uint8_t>(exp ? 1 : 0));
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
				send_reply_bounded(message, &reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgAlwaysOnTop: {
				bool val = true;
				if (message->FindBool("always on top", &val) == B_OK) {
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcAlwaysOnTop = val;
						queue_ipc_command_locked(3, 0, static_cast<uint8_t>(val ? 1 : 0));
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
				send_reply_bounded(message, &reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgAutoRaise: {
				bool val = false;
				if (message->FindBool("auto raise", &val) == B_OK) {
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcAutoRaise = val;
						queue_ipc_command_locked(4, 0, static_cast<uint8_t>(val ? 1 : 0));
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
				send_reply_bounded(message, &reply);
				return B_SKIP_MESSAGE;
			}
			case kMsgAutoHide: {
				bool val = false;
				if (message->FindBool("auto hide", &val) == B_OK) {
					{
						std::lock_guard<std::mutex> lock(gIpcMutex);
						gIpcAutoHide = val;
						queue_ipc_command_locked(5, 0, static_cast<uint8_t>(val ? 1 : 0));
					}
					gWatcherEvents.fetch_or(kEvIpc, std::memory_order_release);
				}
				return B_SKIP_MESSAGE;
			}
			case kMsgReloadSettings: {
				{
					std::lock_guard<std::mutex> lock(gIpcMutex);
					queue_ipc_command_locked(6, 0, 0);
				}
				gWatcherEvents.fetch_or(kEvIpc, std::memory_order_release);
				BMessage reply(B_REPLY);
				reply.AddInt32("error", B_OK);
				send_reply_bounded(message, &reply);
				return B_SKIP_MESSAGE;
			}
			case renku_deskbar::kMsgSetTeamIcon: {
				int32 targetTeam = -1;
				if (message->FindInt32("team", &targetTeam) != B_OK)
					targetTeam = message->ReturnAddress().Team();

				status_t status = B_BAD_VALUE;
				app_info runningInfo;
				if (targetTeam <= 0
					|| be_roster == nullptr
					|| be_roster->GetRunningAppInfo(targetTeam, &runningInfo) != B_OK) {
					status = (targetTeam <= 0) ? B_BAD_VALUE : B_ENTRY_NOT_FOUND;
				} else {
					bool clearAll = false;
					bool hasClear = (message->FindBool("clear", &clearAll) == B_OK && clearAll);
					const char* customName = nullptr;
					bool hasName = (message->FindString("name", &customName) == B_OK);
					int32 width = 0;
					int32 height = 0;
					const void* rawData = nullptr;
					ssize_t rawSize = 0;
					bool hasIconFields = message->HasInt32("width")
						|| message->HasInt32("height")
						|| message->HasData("rgba", B_RAW_TYPE);

					if (hasClear) {
						std::lock_guard<std::mutex> lock(gTeamIconMutex);
						gTeamIconStore.clear(targetTeam);
						status = B_OK;
					} else if (!hasName && !hasIconFields) {
						status = B_BAD_VALUE;
					} else {
						bool ok = true;
						if (hasIconFields) {
							ok = (message->FindInt32("width", &width) == B_OK
								&& message->FindInt32("height", &height) == B_OK
								&& message->FindData("rgba", B_RAW_TYPE, &rawData, &rawSize) == B_OK
								&& rawData != nullptr && rawSize > 0);
						}
						if (ok) {
							std::lock_guard<std::mutex> lock(gTeamIconMutex);
							if (hasIconFields) {
								ok = gTeamIconStore.set_icon(targetTeam, width, height,
									static_cast<const uint8_t*>(rawData),
									static_cast<size_t>(rawSize));
							}
							if (ok && hasName) {
								ok = gTeamIconStore.set_name(targetTeam, customName);
							}
						}
						status = ok ? B_OK : B_BAD_VALUE;
					}

					if (status == B_OK)
						gWatcherEvents.fetch_or(kEvApps, std::memory_order_release);
				}

				if (message->IsSourceWaiting()) {
					BMessage reply(B_REPLY);
					reply.AddInt32("error", status);
					send_reply_bounded(message, &reply);
				}
				return B_SKIP_MESSAGE;
			}
			case kMsgConfigShow: {
				{
					std::lock_guard<std::mutex> lock(gIpcMutex);
					queue_ipc_command_locked(7, 0, 0);
				}
				gWatcherEvents.fetch_or(kEvIpc, std::memory_order_release);
				BMessage reply(B_REPLY);
				reply.AddInt32("error", B_OK);
				send_reply_bounded(message, &reply);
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
				send_reply_bounded(message, &reply);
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
	uint32_t custom_icon_gen;
};
static_assert(sizeof(DbTeamRaw) == 1072, "DbTeamRaw ABI mismatch");
static_assert(offsetof(DbTeamRaw, signature) == 9, "DbTeamRaw::signature offset");
static_assert(offsetof(DbTeamRaw, path) == 169, "DbTeamRaw::path offset");
static_assert(offsetof(DbTeamRaw, name) == 681, "DbTeamRaw::name offset");
static_assert(offsetof(DbTeamRaw, custom_icon_gen) == 1068, "DbTeamRaw::custom_icon_gen offset");
static_assert(offsetof(DbTeamRaw, active_window_title) == 809, "DbTeamRaw::active_window_title offset");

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
static_assert(sizeof(DbWindowRaw) == 280, "DbWindowRaw ABI mismatch");
static_assert(offsetof(DbWindowRaw, frame_w) == 16, "DbWindowRaw::frame_w offset");
static_assert(offsetof(DbWindowRaw, title) == 24, "DbWindowRaw::title offset");

struct DbIpcCommandRaw {
	int32_t kind;
	int32_t value;
	uint8_t flag;
};
static_assert(sizeof(DbIpcCommandRaw) == 12, "DbIpcCommandRaw ABI mismatch");
static_assert(offsetof(DbIpcCommandRaw, flag) == 8, "DbIpcCommandRaw::flag offset");

struct DbRecentRaw {
	int32_t category; // 0 = Application, 1 = Document, 2 = Folder
	char    name[128];
	char    path[1024];
};
static_assert(sizeof(DbRecentRaw) == 1156, "DbRecentRaw ABI mismatch");
static_assert(offsetof(DbRecentRaw, name) == 4, "DbRecentRaw::name offset");
static_assert(offsetof(DbRecentRaw, path) == 132, "DbRecentRaw::path offset");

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
		if (target.IsValid()) {
			BMessage quit(B_QUIT_REQUESTED);
			target.SendMessage(&quit, static_cast<BHandler*>(nullptr), kIpcTimeout);
		}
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
	int32 wsCount = std::clamp<int32>(count_workspaces(), 1, 32);
	uint32 curMask = (curWs >= 0 && curWs < 32)
		? (1u << static_cast<uint32>(curWs)) : 0xFFFFFFFFu;
	std::unordered_set<int32> seenTokens;
	bool sawActive = false;

	auto scanWorkspaceOrder = [&](int32 ws, bool detectActive) {
		int32* tokens = nullptr;
		int32 tokenCount = 0;
		if (BPrivate::get_window_order(ws, &tokens, &tokenCount) == B_OK
			&& tokens != nullptr && tokenCount > 0) {
			for (int32 i = 0; i < tokenCount; ++i) {
				if (!seenTokens.insert(tokens[i]).second)
					continue;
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
				if (detectActive && !sawActive && onCurWs && !info->is_mini) {
					sawActive = true;
					st.active = true;
					st.title = info->name;
				} else if (st.title.empty()) {
					st.title = info->name;
				}
				free(info);
			}
		}
		free(tokens);
	};

	scanWorkspaceOrder(curWs, true);
	for (int32 ws = 0; ws < wsCount; ++ws) {
		if (ws != curWs)
			scanWorkspaceOrder(ws, false);
	}

	BList teamList;
	be_roster->GetAppList(&teamList);

	std::vector<int32_t> liveTeamIds;
	liveTeamIds.reserve(static_cast<size_t>(teamList.CountItems()));
	for (int32 i = 0; i < teamList.CountItems(); ++i) {
		team_id t = static_cast<team_id>(reinterpret_cast<intptr_t>(teamList.ItemAt(i)));
		if (t > 0)
			liveTeamIds.push_back(t);
	}
	{
		std::lock_guard<std::mutex> lock(gTeamIconMutex);
		gTeamIconStore.prune_except(liveTeamIds.data(), liveTeamIds.size());
	}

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
		{
			std::lock_guard<std::mutex> lock(gTeamIconMutex);
			char customName[sizeof(dst.name)];
			if (gTeamIconStore.copy_name(team, customName, sizeof(customName)))
				copy_str(dst.name, sizeof(dst.name), customName);
			dst.custom_icon_gen = gTeamIconStore.icon_generation(team);
		}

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
renku_db_load_team_custom_icon(int32_t team_id, uint8_t* out_bgra, uint32_t out_len)
{
	if (team_id <= 0 || out_bgra == nullptr || out_len < renku_deskbar::kStoredIconBytes)
		return 0;
	std::lock_guard<std::mutex> lock(gTeamIconMutex);
	return gTeamIconStore.copy_icon_32(team_id, out_bgra, out_len) ? 1 : 0;
}

int32_t
renku_db_send_team_icon_ipc(const char* target_sig, int32_t team_id,
	const char* name, int32_t width, int32_t height,
	const uint8_t* bgra, uint32_t bgra_len, uint8_t clear_flag)
{
	if (target_sig == nullptr || target_sig[0] == '\0' || team_id <= 0)
		return -1;
	BMessenger target(target_sig);
	if (!target.IsValid())
		return -2;
	BMessage msg(renku_deskbar::kMsgSetTeamIcon);
	msg.AddInt32("team", team_id);
	if (clear_flag != 0) {
		msg.AddBool("clear", true);
	} else {
		if (name != nullptr && name[0] != '\0')
			msg.AddString("name", name);
		if (width > 0 && height > 0 && bgra != nullptr && bgra_len > 0) {
			msg.AddInt32("width", width);
			msg.AddInt32("height", height);
			msg.AddData("rgba", B_RAW_TYPE, bgra, bgra_len);
		}
	}
	BMessage reply;
	if (target.SendMessage(&msg, &reply, 2000000, 2000000) != B_OK)
		return -3;
	int32 err = B_ERROR;
	if (reply.FindInt32("error", &err) != B_OK)
		return -4;
	return err == B_OK ? 0 : static_cast<int32_t>(err);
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

	int32 curWs = current_workspace();
	uint32 curMask = (curWs >= 0 && curWs < 32) ? (1u << static_cast<uint32>(curWs)) : 0xFFFFFFFFu;
	int32_t written = 0;
	std::unordered_set<int32> seenTokens;

	auto appendWindow = [&](const client_window_info* info, bool isActive) {
		if (written >= max_count)
			return;
		DbWindowRaw& dst = out[written];
		std::memset(&dst, 0, sizeof(dst));
		dst.token = info->server_token;
		dst.team = info->team;
		dst.workspaces = info->workspaces;
		dst.is_minimized = info->is_mini ? 1 : 0;
		dst.is_active = isActive ? 1 : 0;
		int64_t fw = static_cast<int64_t>(info->window_right)
			- static_cast<int64_t>(info->window_left) + 1;
		int64_t fh = static_cast<int64_t>(info->window_bottom)
			- static_cast<int64_t>(info->window_top) + 1;
		dst.frame_w = static_cast<float>(std::clamp<int64_t>(fw, 0, 32768));
		dst.frame_h = static_cast<float>(std::clamp<int64_t>(fh, 0, 32768));
		copy_str(dst.title, sizeof(dst.title), info->name);
		written++;
	};

	// 1. Scan current workspace in exact front-to-back Z-order. Detect global
	//    frontmost window BEFORE filtering by team_ids so background apps never
	//    falsely report is_active=1 (C-3).
	int32* tokens = nullptr;
	int32 tokenCount = 0;
	if (BPrivate::get_window_order(curWs, &tokens, &tokenCount) == B_OK
		&& tokens != nullptr && tokenCount > 0) {
		bool sawFront = false;
		for (int32 i = 0; i < tokenCount && written < max_count; ++i) {
			client_window_info* info = get_window_info(tokens[i]);
			if (info == nullptr)
				continue;
			if (!is_candidate_window(info, selfTeam)) {
				free(info);
				continue;
			}
			bool onCurWs = (info->workspaces & curMask) != 0;
			bool isGlobalFront = (!sawFront && onCurWs && !info->is_mini);
			if (isGlobalFront)
				sawFront = true;

			bool matches = false;
			for (int32_t t = 0; t < team_count; ++t) {
				if (info->team == team_ids[t]) {
					matches = true;
					break;
				}
			}
			if (matches && seenTokens.insert(info->server_token).second) {
				appendWindow(info, isGlobalFront);
			}
			free(info);
		}
	}
	free(tokens);

	// 2. Append any windows belonging to these teams on OTHER workspaces (H-1)
	//    so cross-workspace WS badges and click-to-focus work reliably.
	for (int32_t t = 0; t < team_count && written < max_count; ++t) {
		if (team_ids[t] <= 0 || team_ids[t] == selfTeam)
			continue;
		int32 cnt = 0;
		int32* teamTokens = get_token_list(team_ids[t], &cnt);
		if (teamTokens == nullptr || cnt <= 0) {
			free(teamTokens);
			continue;
		}
		for (int32 i = 0; i < cnt && written < max_count; ++i) {
			if (!seenTokens.insert(teamTokens[i]).second)
				continue;
			client_window_info* info = get_window_info(teamTokens[i]);
			if (info == nullptr)
				continue;
			if (is_candidate_window(info, selfTeam)) {
				appendWindow(info, false);
			}
			free(info);
		}
		free(teamTokens);
	}
	return written;
}

struct RenkuDbPreviewSession {
	BBitmap* bmp = nullptr;
	int32_t maxW = 0;
	int32_t maxH = 0;
};

static int32_t
capture_preview_into_bitmap(BBitmap& bmp, int32_t max_w, int32_t max_h,
	int32_t token, uint8_t* out_bgra, int32_t out_cap,
	int32_t* out_w, int32_t* out_h)
{
	if (bmp.InitCheck() != B_OK || bmp.Bits() == nullptr
		|| bmp.BytesPerRow() <= 0 || bmp.BitsLength() <= 0) {
		return -2;
	}
	std::memset(bmp.Bits(), 0, static_cast<size_t>(bmp.BitsLength()));

	BRect used;
	status_t st = BPrivate::get_window_preview(token, &bmp,
		BPrivate::WINDOW_PREVIEW_FIT, &used);
	if (st != B_OK || !used.IsValid()
		|| !std::isfinite(used.left) || !std::isfinite(used.top)
		|| !std::isfinite(used.right) || !std::isfinite(used.bottom)) {
		return -3;
	}

	// Clamp in float BEFORE casting to int32 to prevent float-to-int UB (DB-M4).
	const float maxXf = static_cast<float>(max_w - 1);
	const float maxYf = static_cast<float>(max_h - 1);
	int32 x0 = static_cast<int32>(std::clamp(std::floor(used.left), 0.0f, maxXf));
	int32 y0 = static_cast<int32>(std::clamp(std::floor(used.top), 0.0f, maxYf));
	int32 x1 = static_cast<int32>(std::clamp(std::floor(used.right), 0.0f, maxXf));
	int32 y1 = static_cast<int32>(std::clamp(std::floor(used.bottom), 0.0f, maxYf));
	if (x1 < x0 || y1 < y0)
		return -4;
	int32 w = std::clamp<int32>(x1 - x0 + 1, 0, max_w - x0);
	int32 h = std::clamp<int32>(y1 - y0 + 1, 0, max_h - y0);
	if (w <= 0 || h <= 0)
		return -4;

	uint64_t required = static_cast<uint64_t>(w) * static_cast<uint64_t>(h) * 4ULL;
	if (required == 0 || required > static_cast<uint64_t>(out_cap))
		return -5;

	uint64_t srcStride = static_cast<uint64_t>(bmp.BytesPerRow());
	uint64_t srcRowNeed = (static_cast<uint64_t>(x0) + static_cast<uint64_t>(w)) * 4ULL;
	uint64_t srcTotalNeed = (static_cast<uint64_t>(y0) + static_cast<uint64_t>(h)) * srcStride;
	if (srcRowNeed > srcStride || srcTotalNeed > static_cast<uint64_t>(bmp.BitsLength()))
		return -6;

	const uint8_t* src = static_cast<const uint8_t*>(bmp.Bits());
	size_t dstStride = static_cast<size_t>(w) * 4u;
	for (int32 row = 0; row < h; ++row) {
		size_t srcOff = static_cast<size_t>(y0 + row) * static_cast<size_t>(srcStride)
			+ static_cast<size_t>(x0) * 4u;
		uint8_t* d = out_bgra + static_cast<size_t>(row) * dstStride;
		std::memcpy(d, src + srcOff, dstStride);
		for (int32 px = 0; px < w; ++px)
			d[static_cast<size_t>(px) * 4u + 3u] = 255;
	}
	*out_w = w;
	*out_h = h;
	return 0;
}

int32_t
renku_db_capture_window_preview(int32_t token, int32_t max_w, int32_t max_h,
	uint8_t* out_bgra, int32_t out_cap, int32_t* out_w, int32_t* out_h)
{
	if (out_bgra == nullptr || out_w == nullptr || out_h == nullptr
		|| max_w < 16 || max_h < 16 || max_w > kMaxPreviewDim || max_h > kMaxPreviewDim
		|| out_cap <= 0) {
		return -1;
	}
	*out_w = 0;
	*out_h = 0;

	BBitmap bmp(BRect(0, 0, static_cast<float>(max_w - 1), static_cast<float>(max_h - 1)),
		B_RGBA32);
	return capture_preview_into_bitmap(bmp, max_w, max_h, token, out_bgra, out_cap, out_w, out_h);
}

void*
renku_db_preview_session_create(int32_t max_w, int32_t max_h)
{
	if (max_w < 16 || max_h < 16 || max_w > kMaxPreviewDim || max_h > kMaxPreviewDim)
		return nullptr;
	BBitmap* bmp = new (std::nothrow) BBitmap(
		BRect(0, 0, static_cast<float>(max_w - 1), static_cast<float>(max_h - 1)),
		B_RGBA32);
	if (bmp == nullptr || bmp->InitCheck() != B_OK || bmp->Bits() == nullptr) {
		delete bmp;
		return nullptr;
	}
	auto* session = new (std::nothrow) RenkuDbPreviewSession();
	if (session == nullptr) {
		delete bmp;
		return nullptr;
	}
	session->bmp = bmp;
	session->maxW = max_w;
	session->maxH = max_h;
	return session;
}

void
renku_db_preview_session_destroy(void* handle)
{
	auto* session = static_cast<RenkuDbPreviewSession*>(handle);
	if (session == nullptr)
		return;
	delete session->bmp;
	session->bmp = nullptr;
	delete session;
}

int32_t
renku_db_preview_session_capture(void* handle, int32_t token,
	uint8_t* out_bgra, int32_t out_cap, int32_t* out_w, int32_t* out_h)
{
	auto* session = static_cast<RenkuDbPreviewSession*>(handle);
	if (session == nullptr || session->bmp == nullptr
		|| out_bgra == nullptr || out_w == nullptr || out_h == nullptr || out_cap <= 0) {
		return -1;
	}
	*out_w = 0;
	*out_h = 0;
	return capture_preview_into_bitmap(
		*session->bmp, session->maxW, session->maxH, token, out_bgra, out_cap, out_w, out_h);
}

static bool
has_parent_traversal(const char* p)
{
	if (p == nullptr)
		return true;
	const char* cur = p;
	while (*cur != '\0') {
		if (cur[0] == '.' && cur[1] == '.'
			&& (cur == p || cur[-1] == '/')
			&& (cur[2] == '\0' || cur[2] == '/')) {
			return true;
		}
		++cur;
	}
	return false;
}

static bool
validate_window_token(int32_t token)
{
	if (token <= 0)
		return false;
	thread_info ti;
	team_id selfTeam = -1;
	if (get_thread_info(find_thread(nullptr), &ti) == B_OK)
		selfTeam = ti.team;
	client_window_info* info = get_window_info(token);
	if (info == nullptr)
		return false;
	bool ok = is_candidate_window(info, selfTeam);
	free(info);
	return ok;
}

int32_t
renku_db_focus_window(int32_t token, uint32_t workspaces)
{
	if (!validate_window_token(token))
		return -1;
	int32 curWs = current_workspace();
	int32 wsCount = std::clamp<int32>(count_workspaces(), 1, 32);
	uint32 curMask = (curWs >= 0 && curWs < 32) ? (1u << static_cast<uint32>(curWs)) : 0u;
	if (workspaces != 0 && (workspaces & curMask) == 0) {
		for (int32 ws = 0; ws < wsCount; ++ws) {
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
renku_db_minimize_window(int32_t token)
{
	if (!validate_window_token(token))
		return -1;
	do_window_action(token, B_MINIMIZE_WINDOW, BRect(0, 0, 0, 0), false);
	return 0;
}

int32_t
renku_db_query_workspaces(int32_t* out_current, int32_t* out_count)
{
	int32 cnt = std::clamp<int32>(count_workspaces(), 1, 32);
	int32 cur = std::clamp<int32>(current_workspace(), 0, cnt - 1);
	if (out_current != nullptr)
		*out_current = cur;
	if (out_count != nullptr)
		*out_count = cnt;
	return 0;
}

int32_t
renku_db_activate_workspace(int32_t index)
{
	int32 cnt = std::clamp<int32>(count_workspaces(), 1, 32);
	if (index < 0 || index >= cnt)
		return -1;
	activate_workspace(index);
	return 0;
}

int32_t
renku_db_raise_deskbar_window(void)
{
	BMessenger target;
	{
		std::lock_guard<std::mutex> lock(gIpcMutex);
		target = gTrayMessenger;
	}
	if (!target.IsValid())
		return -1;
	BMessage msg(kMsgRaiseDeskbar);
	return target.SendMessage(&msg, static_cast<BHandler*>(nullptr),
		kIpcTimeout) == B_OK ? 0 : -2;
}

int32_t
renku_db_move_deskbar_window(float x, float y)
{
	if (!std::isfinite(x) || !std::isfinite(y))
		return -1;
	BMessenger target;
	{
		std::lock_guard<std::mutex> lock(gIpcMutex);
		target = gTrayMessenger;
	}
	if (!target.IsValid())
		return -2;
	BMessage msg(kMsgMoveDeskbar);
	msg.AddFloat("x", x);
	msg.AddFloat("y", y);
	return target.SendMessage(&msg, static_cast<BHandler*>(nullptr),
		kIpcTimeout) == B_OK ? 0 : -3;
}

int32_t
renku_db_launch_with_files(const char* app_path, const char* app_sig,
	const char* const* file_paths, int32_t file_count)
{
	if (be_roster == nullptr || file_paths == nullptr
		|| file_count <= 0 || file_count > 32) {
		return -1;
	}
	BMessage refs(B_REFS_RECEIVED);
	int32 added = 0;
	for (int32_t i = 0; i < file_count; ++i) {
		const char* fp = file_paths[i];
		if (fp == nullptr || fp[0] != '/' || has_parent_traversal(fp))
			continue;
		// Paths are already canonicalized by Rust; avoid re-traversing symlinks.
		BEntry fe(fp, false);
		entry_ref fref;
		if (fe.InitCheck() == B_OK && fe.Exists()
			&& (fe.IsFile() || fe.IsDirectory())
			&& fe.GetRef(&fref) == B_OK) {
			if (refs.AddRef("refs", &fref) == B_OK)
				added++;
		}
	}
	if (added == 0)
		return -2;

	status_t st = B_ERROR;
	team_id team = -1;
	if (app_path != nullptr && app_path[0] == '/' && !has_parent_traversal(app_path)) {
		BEntry ae(app_path, true);
		entry_ref aref;
		if (ae.InitCheck() == B_OK && ae.Exists() && ae.IsFile()
			&& ae.GetRef(&aref) == B_OK) {
			struct stat aStat = {};
			bool isExec = (ae.GetStat(&aStat) == B_OK && (aStat.st_mode & 0111) != 0);
			bool hasSig = false;
			BFile aFile(&ae, B_READ_ONLY);
			if (aFile.InitCheck() == B_OK) {
				BAppFileInfo aInfo(&aFile);
				char sigBuf[B_MIME_TYPE_LENGTH] = {};
				hasSig = (aInfo.InitCheck() == B_OK
					&& aInfo.GetSignature(sigBuf) == B_OK && sigBuf[0] != '\0');
			}
			if (isExec || hasSig) {
				st = be_roster->Launch(&aref, &refs, &team);
				if (st == B_ALREADY_RUNNING)
					team = be_roster->TeamFor(&aref);
			}
		}
	}
	if (st != B_OK && st != B_ALREADY_RUNNING
		&& app_sig != nullptr
		&& std::strncmp(app_sig, "application/", 12) == 0
		&& std::strlen(app_sig) < B_MIME_TYPE_LENGTH) {
		st = be_roster->Launch(app_sig, &refs, &team);
		if (st == B_ALREADY_RUNNING)
			team = be_roster->TeamFor(app_sig);
	}
	if (st == B_ALREADY_RUNNING && team > 0) {
		// BRoster::Launch already delivered the B_REFS_RECEIVED message to
		// the running single-launch team; just bring it to front.
		be_roster->ActivateApp(team);
		return 0;
	}
	return (st == B_OK) ? 0 : static_cast<int32_t>(st);
}

int32_t
renku_db_init_popover_handle(void)
{
	if (be_app == nullptr)
		return -1;
	BMessenger found;
	if (be_app->LockWithTimeout(kIpcTimeout) != B_OK)
		return -2;
	int32 count = be_app->CountWindows();
	for (int32 i = 0; i < count; ++i) {
		BWindow* win = be_app->WindowAt(i);
		if (win == nullptr)
			continue;
		if (win->LockWithTimeout(20000) == B_OK) {
			bool matched = (win->Title() != nullptr
				&& std::strcmp(win->Title(), "DeskbarPopover") == 0
				&& win->FindView("renku_gpui_surface") != nullptr);
			if (matched) {
				// Construct BMessenger WHILE win is still locked to eliminate UAF/TOCTOU (SEC-H2).
				found = BMessenger(nullptr, win);
			}
			win->Unlock();
			if (matched)
				break;
		}
	}
	be_app->Unlock();
	if (!found.IsValid())
		return -3;
	std::lock_guard<std::mutex> lock(gIpcMutex);
	gPopoverMessenger = found;
	return 0;
}

int32_t
renku_db_set_popover_focusable(int32_t focusable)
{
	BMessenger winMessenger;
	{
		std::lock_guard<std::mutex> lock(gIpcMutex);
		winMessenger = gPopoverMessenger;
	}
	if (!winMessenger.IsValid())
		return -1;
	if (winMessenger.LockTargetWithTimeout(50000) != B_OK)
		return -2;
	BLooper* looper = nullptr;
	winMessenger.Target(&looper);
	BWindow* popWin = dynamic_cast<BWindow*>(looper);
	if (popWin == nullptr) {
		if (looper != nullptr)
			looper->Unlock();
		return -3;
	}
	uint32 flags = popWin->Flags();
	if (focusable != 0) {
		if ((flags & B_AVOID_FOCUS) != 0)
			popWin->SetFlags(flags & ~B_AVOID_FOCUS);
		if (!popWin->IsHidden())
			popWin->Activate(true);
	} else {
		if ((flags & B_AVOID_FOCUS) == 0)
			popWin->SetFlags(flags | B_AVOID_FOCUS);
		if (!popWin->IsHidden() && popWin->IsActive())
			popWin->Activate(false);
	}
	popWin->Unlock();
	return 0;
}

int32_t
renku_db_list_recent_items(DbRecentRaw* out, int32_t max_count)
{
	if (be_roster == nullptr || out == nullptr || max_count <= 0)
		return 0;

	int32_t written = 0;
	std::unordered_set<std::string> seenPaths;
	auto appendRefs = [&](const BMessage& msg, int32_t category, int32_t cap) {
		entry_ref ref;
		int32_t addedForCat = 0;
		for (int32 i = 0;
			written < max_count && addedForCat < cap
				&& msg.FindRef("refs", i, &ref) == B_OK;
			++i) {
			BEntry entry(&ref, true);
			if (entry.InitCheck() != B_OK || !entry.Exists())
				continue;
			if (category == 2) {
				if (!entry.IsDirectory())
					continue;
			} else {
				if (!entry.IsFile())
					continue;
			}
			BPath path;
			if (entry.GetPath(&path) != B_OK || path.Path() == nullptr)
				continue;
			const char* fullPath = path.Path();
			size_t pathLen = std::strlen(fullPath);
			if (pathLen == 0 || fullPath[0] != '/'
				|| pathLen >= sizeof(DbRecentRaw::path)) {
				continue;
			}
			const char* leaf = path.Leaf();
			if (leaf == nullptr || leaf[0] == '\0' || leaf[0] == '.')
				continue;
			if (!seenPaths.insert(std::string(fullPath, pathLen)).second)
				continue;
			DbRecentRaw& dst = out[written];
			std::memset(&dst, 0, sizeof(dst));
			dst.category = category;
			copy_str(dst.name, sizeof(dst.name), leaf);
			copy_str(dst.path, sizeof(dst.path), fullPath);
			written++;
			addedForCat++;
		}
	};

	BMessage appsMsg;
	be_roster->GetRecentApps(&appsMsg, 10);
	appendRefs(appsMsg, 0, 8);

	BMessage docsMsg;
	be_roster->GetRecentDocuments(&docsMsg, 12);
	appendRefs(docsMsg, 1, 10);

	BMessage foldersMsg;
	be_roster->GetRecentFolders(&foldersMsg, 10);
	appendRefs(foldersMsg, 2, 8);

	return written;
}

int32_t
renku_db_close_window(int32_t token)
{
	client_window_info* info = get_window_info(token);
	if (info == nullptr)
		return -1;
	team_id team = info->team;
	port_id clientPort = info->client_port;
	int32 clientToken = info->client_token;
	free(info);

	if (team <= 0 || clientPort < 0)
		return -2;

	BMessenger target;
	BMessenger::Private(target).SetTo(team, clientPort, clientToken);
	if (!target.IsValid())
		return -3;
	BMessage quit(B_QUIT_REQUESTED);
	return target.SendMessage(&quit, static_cast<BHandler*>(nullptr),
		kIpcTimeout) == B_OK ? 0 : -4;
}

int32_t
renku_db_quit_team(int32_t team_id_val)
{
	if (team_id_val <= 0)
		return -1;
	BMessenger target(nullptr, team_id_val);
	if (!target.IsValid())
		return -2;
	BMessage quit(B_QUIT_REQUESTED);
	return target.SendMessage(&quit, static_cast<BHandler*>(nullptr),
		kIpcTimeout) == B_OK ? 0 : -3;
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
	if (st == B_ALREADY_RUNNING) {
		team_id team = be_roster->TeamFor(&ref);
		if (team > 0)
			be_roster->ActivateApp(team);
		return 0;
	}
	if (st != B_OK) {
		char errBuf[96] = {};
		const char* errStr = (strerror_r(st, errBuf, sizeof(errBuf)) == 0)
			? errBuf
			: "unknown error";
		std::fprintf(stderr, "[RenkuDeskbar] launch_path(%s) failed: %s (0x%x)\n",
			path, errStr, static_cast<unsigned>(st));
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
	if (st == B_ALREADY_RUNNING) {
		team_id team = be_roster->TeamFor(sig);
		if (team > 0)
			be_roster->ActivateApp(team);
		return 0;
	}
	if (st != B_OK) {
		char errBuf[96] = {};
		const char* errStr = (strerror_r(st, errBuf, sizeof(errBuf)) == 0)
			? errBuf
			: "unknown error";
		std::fprintf(stderr, "[RenkuDeskbar] launch_signature(%s) failed: %s (0x%x)\n",
			sig, errStr, static_cast<unsigned>(st));
		return static_cast<int32_t>(st);
	}
	return 0;
}

int32_t
renku_db_inspect_app_path(const char* path, char* out_sig, uint32_t sig_cap,
	char* out_name, uint32_t name_cap)
{
	if (out_sig != nullptr && sig_cap > 0)
		out_sig[0] = '\0';
	if (out_name != nullptr && name_cap > 0)
		out_name[0] = '\0';
	if (path == nullptr || path[0] == '\0')
		return -1;
	BEntry entry(path, true);
	if (entry.InitCheck() != B_OK || !entry.Exists() || !entry.IsFile())
		return -2;

	bool hasSig = false;
	BFile file(&entry, B_READ_ONLY);
	if (file.InitCheck() == B_OK) {
		BAppFileInfo info(&file);
		char sigBuf[B_MIME_TYPE_LENGTH] = {};
		if (info.InitCheck() == B_OK && info.GetSignature(sigBuf) == B_OK
			&& sigBuf[0] != '\0') {
			copy_str(out_sig, sig_cap, sigBuf);
			hasSig = true;
		}
	}

	struct stat st = {};
	bool isExec = (entry.GetStat(&st) == B_OK && (st.st_mode & 0111) != 0);
	if (!hasSig && !isExec)
		return -3;

	char nameBuf[B_FILE_NAME_LENGTH] = {};
	if (entry.GetName(nameBuf) == B_OK)
		copy_str(out_name, name_cap, nameBuf);
	return 0;
}

int32_t
renku_db_read_icon_png_attr(const char* path, uint8_t* out_buf, uint32_t out_cap)
{
	if (path == nullptr || path[0] == '\0' || out_buf == nullptr || out_cap < 8)
		return -1;
	static constexpr uint32_t kMaxIconPngBytes = 65536;
	uint32_t cap = std::min(out_cap, kMaxIconPngBytes);

	BEntry entry(path, true);
	if (entry.InitCheck() != B_OK || !entry.Exists())
		return -2;
	BNode node(&entry);
	if (node.InitCheck() != B_OK)
		return -3;
	attr_info ai;
	if (node.GetAttrInfo("RSL:ICON_PNG", &ai) != B_OK)
		return 0;
	if (ai.size < 8 || static_cast<uint64_t>(ai.size) > cap)
		return -4;
	ssize_t n = node.ReadAttr("RSL:ICON_PNG", B_ANY_TYPE, 0, out_buf,
		static_cast<size_t>(ai.size));
	if (n != ai.size)
		return -5;
	return static_cast<int32_t>(n);
}

int32_t
renku_db_load_icon_bgra(const char* path, const char* sig, uint32_t dim,
	uint8_t* out_bgra, uint32_t out_cap)
{
	if (out_bgra == nullptr || dim < 16 || dim > 128)
		return -1;
	uint64_t required = static_cast<uint64_t>(dim) * static_cast<uint64_t>(dim) * 4ULL;
	if (static_cast<uint64_t>(out_cap) < required)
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
	if (bmp.InitCheck() != B_OK || bmp.Bits() == nullptr
		|| bmp.BytesPerRow() <= 0 || bmp.BitsLength() <= 0) {
		return -3;
	}
	std::memset(bmp.Bits(), 0, static_cast<size_t>(bmp.BitsLength()));

	bool loaded = false;
	{
		BFile file(&ref, B_READ_ONLY);
		if (file.InitCheck() == B_OK) {
			BAppFileInfo appInfo(&file);
			if (appInfo.InitCheck() == B_OK
				&& appInfo.GetIcon(&bmp, static_cast<icon_size>(dim)) == B_OK) {
				loaded = true;
			}
		}
	}
	if (!loaded
		&& BNodeInfo::GetTrackerIcon(&ref, &bmp, static_cast<icon_size>(dim)) != B_OK) {
		return -4;
	}

	size_t rowBytes = static_cast<size_t>(dim) * 4u;
	uint64_t stride = static_cast<uint64_t>(bmp.BytesPerRow());
	if (stride < rowBytes
		|| static_cast<uint64_t>(dim) * stride > static_cast<uint64_t>(bmp.BitsLength())) {
		return -5;
	}
	const uint8_t* src = static_cast<const uint8_t*>(bmp.Bits());
	for (uint32_t y = 0; y < dim; ++y) {
		std::memcpy(out_bgra + static_cast<size_t>(y) * rowBytes,
			src + static_cast<size_t>(y) * static_cast<size_t>(stride), rowBytes);
	}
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
	thread_id looperTid = -1;
	{
		std::lock_guard<std::mutex> guard(gWatcherMutex);
		if (gWatcherLooper != nullptr) {
			BMessenger target(nullptr, gWatcherLooper);
			if (be_roster != nullptr)
				be_roster->StopWatching(target);
			if (gWatcherLooper->Lock()) {
				looperTid = gWatcherLooper->Thread();
				gWatcherLooper->Quit();
			}
			gWatcherLooper = nullptr;
		}
	}
	if (looperTid >= 0 && looperTid != find_thread(nullptr)) {
		status_t exitVal = B_OK;
		while (wait_for_thread(looperTid, &exitVal) == B_INTERRUPTED) {
		}
	}
	return 0;
}

int32_t
renku_db_ipc_install(int32_t initial_location, uint8_t expanded,
	uint8_t always_on_top, uint8_t auto_raise, uint8_t auto_hide)
{
	if (be_app == nullptr)
		return -1;
	{
		std::lock_guard<std::mutex> lock(gIpcMutex);
		gIpcLocation = (initial_location >= 0 && initial_location <= 5) ? initial_location : 1;
		gIpcExpanded = (expanded != 0);
		gIpcAlwaysOnTop = (always_on_top != 0);
		gIpcAutoRaise = (auto_raise != 0);
		gIpcAutoHide = (auto_hide != 0);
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
renku_db_ipc_uninstall(void)
{
	if (be_app == nullptr)
		return;
	if (be_app->Lock()) {
		if (gDeskbarFilter != nullptr) {
			be_app->RemoveCommonFilter(gDeskbarFilter);
			delete gDeskbarFilter;
			gDeskbarFilter = nullptr;
		}
		be_app->Unlock();
	}
}

void
renku_db_ipc_update_state(int32_t location, uint8_t expanded,
	uint8_t always_on_top, uint8_t auto_raise, uint8_t auto_hide)
{
	std::lock_guard<std::mutex> lock(gIpcMutex);
	if (location >= 0 && location <= 5)
		gIpcLocation = location;
	gIpcExpanded = (expanded != 0);
	gIpcAlwaysOnTop = (always_on_top != 0);
	gIpcAutoRaise = (auto_raise != 0);
	gIpcAutoHide = (auto_hide != 0);
}

int32_t
renku_db_ipc_poll_command(DbIpcCommandRaw* out)
{
	if (out == nullptr)
		return 0;
	std::lock_guard<std::mutex> lock(gIpcMutex);
	for (int i = 0; i < kIpcCommandSlots; ++i) {
		if (gIpcPendingMask[i]) {
			gIpcPendingMask[i] = false;
			out->kind = gIpcPendingSlots[i].kind;
			out->value = gIpcPendingSlots[i].value;
			out->flag = gIpcPendingSlots[i].flag;
			return 1;
		}
	}
	return 0;
}

static bool
is_renku_deskbar_app(const app_info& info)
{
	BPath path(&info.ref);
	if (path.InitCheck() != B_OK || path.Path() == nullptr)
		return false;
	return std::strcmp(path.Path(), "/boot/system/apps/Deskbar") == 0
		|| std::strcmp(path.Path(), "/boot/home/config/apps/Deskbar") == 0
		|| std::strcmp(path.Path(), "/boot/system/apps/RenkuDeskbar") == 0
		|| std::strcmp(path.Path(), "/boot/home/config/apps/RenkuDeskbar") == 0;
}

int32_t
renku_db_notify_settings_changed(void)
{
	if (be_roster == nullptr)
		return 0;
	int32_t notified = 0;

	app_info tskbInfo;
	if (be_roster->GetAppInfo("application/x-vnd.Be-TSKB", &tskbInfo) == B_OK
		&& is_renku_deskbar_app(tskbInfo)) {
		BMessenger msgr(nullptr, tskbInfo.team);
		if (msgr.IsValid()) {
			BMessage msg(kMsgReloadSettings);
			if (msgr.SendMessage(&msg, static_cast<BHandler*>(nullptr),
				kIpcTimeout) == B_OK) {
				++notified;
			}
		}
	}

	if (be_roster->IsRunning("application/x-vnd.RenkuOS-Deskbar")) {
		BMessenger msgr("application/x-vnd.RenkuOS-Deskbar");
		if (msgr.IsValid()) {
			BMessage msg(kMsgReloadSettings);
			if (msgr.SendMessage(&msg, static_cast<BHandler*>(nullptr),
				kIpcTimeout) == B_OK) {
				++notified;
			}
		}
	}
	return notified;
}

int32_t
renku_db_runtime_status(void)
{
	if (be_roster == nullptr)
		return 0;
	app_info info;
	if (be_roster->GetAppInfo("application/x-vnd.Be-TSKB", &info) == B_OK) {
		return is_renku_deskbar_app(info) ? 2 : 1;
	}
	if (be_roster->IsRunning("application/x-vnd.RenkuOS-Deskbar"))
		return 2;
	return 0;
}

int32_t
renku_db_switch_to_renku_deskbar(void)
{
	if (be_roster == nullptr)
		return -1;
	BEntry entry("/boot/system/apps/Deskbar", false);
	if (entry.InitCheck() != B_OK || !entry.Exists() || !entry.IsFile())
		entry.SetTo("/boot/system/apps/RenkuDeskbar", false);
	entry_ref ref;
	if (entry.InitCheck() != B_OK || !entry.Exists() || !entry.IsFile()
		|| entry.GetRef(&ref) != B_OK) {
		return -2;
	}
	const char* args[1] = {"--replace"};
	status_t st = be_roster->Launch(&ref, 1, args);
	return (st == B_OK || st == B_ALREADY_RUNNING) ? 0 : static_cast<int32_t>(st);
}

int32_t
renku_db_replicant_tray_init(float x, float y, float w, float h,
	uint32_t bg_rgb, uint32_t fg_rgb, uint8_t vertical_wrap,
	uint8_t persist_settings)
{
	if (be_app == nullptr)
		return -1;

	BMessenger winMessenger;
	if (be_app->Lock()) {
		int32 count = be_app->CountWindows();
		BWindow* fallback = nullptr;
		for (int32 i = 0; i < count; ++i) {
			BWindow* win = be_app->WindowAt(i);
			if (win == nullptr)
				continue;
			if (fallback == nullptr)
				fallback = win;
			bool matched = false;
			if (win->LockWithTimeout(50000) == B_OK) {
				matched = (win->Title() != nullptr
					&& std::strcmp(win->Title(), "Deskbar") == 0);
				win->Unlock();
			}
			if (matched) {
				winMessenger = BMessenger(nullptr, win);
				break;
			}
		}
		if (!winMessenger.IsValid() && fallback != nullptr)
			winMessenger = BMessenger(nullptr, fallback);
		be_app->Unlock();
	}
	if (!winMessenger.IsValid())
		return -2;

	if (!winMessenger.LockTarget())
		return -3;

	BLooper* looper = nullptr;
	winMessenger.Target(&looper);
	BWindow* deskbarWindow = dynamic_cast<BWindow*>(looper);
	if (deskbarWindow == nullptr) {
		if (looper != nullptr)
			looper->Unlock();
		return -3;
	}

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

	float initW = std::isfinite(w) ? std::clamp(w, 1.0f, 4096.0f) : 1.0f;
	float initH = std::isfinite(h) ? std::clamp(h, 1.0f, 4096.0f) : 1.0f;
	float initX = std::isfinite(x) ? x : 0.0f;
	float initY = std::isfinite(y) ? y : 0.0f;
	BRect frame(initX, initY, initX + initW - 1.0f, initY + initH - 1.0f);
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
	{
		std::lock_guard<std::mutex> lock(gTrayMetricsMutex);
		gPendingTrayConfig.x = x;
		gPendingTrayConfig.y = y;
		gPendingTrayConfig.w = w;
		gPendingTrayConfig.h = h;
		gPendingTrayConfig.visible = (visible != 0);
		gPendingTrayConfig.bgRgb = bg_rgb;
		gPendingTrayConfig.fgRgb = fg_rgb;
		gPendingTrayConfig.verticalWrap = (vertical_wrap != 0);
		gPendingTrayConfig.valid = true;
	}

	BMessenger target;
	{
		std::lock_guard<std::mutex> lock(gIpcMutex);
		target = gTrayMessenger;
	}
	if (!target.IsValid())
		return;

	BMessage msg(kMsgTrayConfigure);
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
	uint64_t expectedGen = 0;
	{
		std::lock_guard<std::mutex> lock(gSlideHideMutex);
		if (gSlideHideDeadlineUs <= 0 || system_time() < gSlideHideDeadlineUs)
			return;
		expectedGen = gSlideHideGen;
		gSlideHideDeadlineUs = 0;
	}
	BMessenger target;
	{
		std::lock_guard<std::mutex> lock(gIpcMutex);
		target = gTrayMessenger;
	}
	if (target.IsValid()) {
		BMessage restore(kMsgSetSlideHidden);
		restore.AddBool("hidden", false);
		restore.AddUInt64("watchdog_gen", expectedGen);
		target.SendMessage(&restore, static_cast<BHandler*>(nullptr), kIpcTimeout);
	}
}

int32_t
renku_db_system_power(int32_t reboot)
{
	// Native registrar shutdown/reboot request matching classic Haiku Deskbar
	// (BarApp.cpp -> BRoster::Private(roster).ShutDown(reboot, false, false)).
	// Previously this targeted "application/x-vnd.Be-ROST" which does not exist
	// on Haiku/RenkuOS (registrar is "application/x-vnd.haiku-registrar" via
	// BLaunchRoster).
	BRoster roster;
	BRoster::Private rosterPrivate(roster);
	status_t err = rosterPrivate.ShutDown(reboot != 0, false, false);
	return err == B_OK ? 0 : -1;
}

} // extern "C"
