//! `menu_items` on real UI Automation, over windows whose control trees are given here.

use super::*;
use windows::{
    Win32::{
        Foundation::{LPARAM, LRESULT, WPARAM},
        System::Ole::{SafeArrayCreateVector, SafeArrayPutElement},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
            GetMessageW, GetWindowLongPtrW, MSG, PostThreadMessageW, RegisterClassW, SW_SHOWNA,
            SetWindowLongPtrW, ShowWindow, WINDOW_EX_STYLE, WM_GETOBJECT, WM_QUIT, WNDCLASSW,
            WS_POPUP,
        },
    },
    core::{BSTR, IUnknown, w},
};

struct Node {
    kind: UIA_CONTROLTYPE_ID,
    name: &'static str,
    children: Vec<Node>,
}

fn node(kind: UIA_CONTROLTYPE_ID, name: &'static str, children: Vec<Node>) -> Node {
    Node {
        kind,
        name,
        children,
    }
}

fn row(name: &'static str) -> Node {
    node(UIA_ListItemControlTypeId, name, Vec::new())
}

fn group(rows: Vec<Node>) -> Node {
    node(UIA_GroupControlTypeId, "Group", rows)
}

fn combo(name: &'static str, rows: Vec<Node>) -> Node {
    let list = node(UIA_ListControlTypeId, "", rows);
    node(UIA_ComboBoxControlTypeId, name, vec![list])
}

fn menu(command: &'static str) -> Node {
    let command = node(UIA_MenuItemControlTypeId, command, Vec::new());
    node(UIA_MenuControlTypeId, "Popup", vec![command])
}

/// The control at `path` (child positions from the root) of the tree a window shows.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot
)]
struct Provider {
    window: isize,
    tree: &'static Node,
    path: Vec<usize>,
}

impl Provider {
    fn at(&self, path: Vec<usize>) -> Option<Provider> {
        path.iter()
            .try_fold(self.tree, |node, &i| node.children.get(i))?;
        Some(Provider {
            window: self.window,
            tree: self.tree,
            path,
        })
    }

    fn node(&self) -> &'static Node {
        self.path
            .iter()
            .fold(self.tree, |node, &i| &node.children[i])
    }
}

#[allow(non_snake_case)]
impl IRawElementProviderSimple_Impl for Provider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<IUnknown> {
        Err(Error::empty())
    }

    #[allow(non_upper_case_globals)]
    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(match property {
            UIA_ControlTypePropertyId => VARIANT::from(self.node().kind.0),
            UIA_NamePropertyId => VARIANT::from(BSTR::from(self.node().name)),
            _ => VARIANT::default(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if self.path.is_empty() {
            unsafe { UiaHostProviderFromHwnd(HWND(self.window as _)) }
        } else {
            Err(Error::empty())
        }
    }
}

#[allow(non_snake_case, non_upper_case_globals)]
impl IRawElementProviderFragment_Impl for Provider_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let mut path = self.path.clone();
        let last = self.node().children.len().checked_sub(1);
        let found = match direction {
            NavigateDirection_FirstChild => Some(0),
            NavigateDirection_LastChild => last,
            NavigateDirection_NextSibling => path.pop().map(|i| i + 1),
            NavigateDirection_PreviousSibling => path.pop().and_then(|i| i.checked_sub(1)),
            _ => {
                path.pop().ok_or_else(Error::empty)?;
                return Ok(self.at(path).ok_or_else(Error::empty)?.into());
            }
        };
        path.push(found.ok_or_else(Error::empty)?);
        Ok(self.at(path).ok_or_else(Error::empty)?.into())
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        if self.path.is_empty() {
            return Ok(std::ptr::null_mut());
        }
        let id: Vec<i32> = std::iter::once(UiaAppendRuntimeId as i32)
            .chain(self.path.iter().map(|&i| i as i32))
            .collect();
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, id.len() as u32);
            for (i, part) in id.iter().enumerate() {
                SafeArrayPutElement(array, &(i as i32), (part as *const i32).cast())?;
            }
            Ok(array)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(UiaRect {
            left: 20.0,
            top: 20.0,
            width: 40.0,
            height: 20.0,
        })
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(self.at(Vec::new()).ok_or_else(Error::empty)?.into())
    }
}

#[allow(non_snake_case)]
impl IRawElementProviderFragmentRoot_Impl for Provider_Impl {
    fn ElementProviderFromPoint(&self, _: f64, _: f64) -> Result<IRawElementProviderFragment> {
        Err(Error::empty())
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        Err(Error::empty())
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let tree = GetWindowLongPtrW(window, GWLP_USERDATA) as *const Node;
        if message == WM_GETOBJECT && lparam.0 as i32 == UiaRootObjectId && !tree.is_null() {
            let root: IRawElementProviderSimple = Provider {
                window: window.0 as isize,
                tree: &*tree,
                path: Vec::new(),
            }
            .into();
            return UiaReturnRawElementProvider(window, wparam, lparam, &root);
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

/// Show one top-level window for each tree, on a thread of its own, and give `check`
/// the first.
fn with_windows(trees: Vec<Node>, check: impl FnOnce(&Session)) {
    let _turn = PROCESS_WINDOWS
        .lock()
        .unwrap_or_else(|held| held.into_inner());
    let (ready, shown) = mpsc::channel();
    let ui = thread::spawn(move || unsafe {
        let class = w!("HowlMenuItemsFixture");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            lpszClassName: class,
            ..Default::default()
        });
        let windows: Vec<HWND> = trees
            .into_iter()
            .map(|tree| {
                let window = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    w!("Howl menu items fixture"),
                    WS_POPUP,
                    20,
                    20,
                    240,
                    160,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let tree: &'static Node = Box::leak(Box::new(tree));
                SetWindowLongPtrW(window, GWLP_USERDATA, tree as *const Node as isize);
                let _ = ShowWindow(window, SW_SHOWNA);
                window
            })
            .collect();
        ready.send(windows[0].0 as isize).unwrap();
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
        for window in windows {
            let _ = DestroyWindow(window);
        }
    });
    let window = HWND(shown.recv().unwrap() as _);
    let (reader, _events, _executor) = NativeUi::for_window(window).unwrap();
    let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(&reader.shared)));
    let thread = window_owner(window).unwrap().0;
    unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)) }.unwrap();
    ui.join().unwrap();
    if let Err(failed) = checked {
        std::panic::resume_unwind(failed);
    }
}

fn names(session: &Session, opener: Option<&str>, hidden: bool) -> Vec<String> {
    let opener = opener.map(|name| unsafe {
        let named = session
            .automation
            .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(BSTR::from(name)))
            .unwrap();
        session
            .root
            .FindFirst(TreeScope_Descendants, &named)
            .unwrap()
    });
    session
        .menu_items(opener.as_ref(), hidden)
        .into_iter()
        .map(|(_, name)| name)
        .collect()
}

/// A repeated name must stay repeated, so that choosing it is refused as ambiguous.
#[test]
fn a_combo_lists_plain_and_grouped_items_in_order_with_repeats() {
    let sizes = vec![
        row("Small"),
        group(vec![row("Small"), group(vec![row("Medium")])]),
        group(Vec::new()),
        row("Large"),
    ];
    let window = node(
        UIA_WindowControlTypeId,
        "Window",
        vec![combo("Size", sizes)],
    );
    with_windows(vec![window], |session| {
        assert_eq!(
            names(session, Some("Size"), true),
            ["Small", "Small", "Medium", "Large"]
        );
    });
}

/// Groups take no room from the items, so none is cut off and a repeat stays a repeat.
#[test]
fn a_long_combo_lists_every_item_however_many_groups_it_has() {
    let rows = |count: usize| {
        let mut names = vec!["Row"; count];
        names[0] = "Small";
        names[count - 2] = "Medium";
        names[count - 1] = "Small";
        names
    };
    let sizes = |count, groups| {
        let mut parts: Vec<Node> = rows(count).into_iter().map(row).collect();
        parts.splice(1..1, (0..groups).map(|_| group(Vec::new())));
        parts
    };
    let window = node(
        UIA_WindowControlTypeId,
        "Window",
        vec![
            combo("Many items", sizes(511, 4)),
            combo("Many groups", sizes(3, 520)),
            combo("Over 512 items", sizes(600, 1)),
        ],
    );
    with_windows(vec![window], |session| {
        assert_eq!(names(session, Some("Many items"), true), rows(511));
        assert_eq!(names(session, Some("Many groups"), true), rows(3));
        assert_eq!(names(session, Some("Over 512 items"), true), rows(600));
    });
}

#[test]
fn combos_and_lists_never_list_another_menus_items() {
    let list = |name, rows| node(UIA_ListControlTypeId, name, rows);
    let window = node(
        UIA_WindowControlTypeId,
        "Window",
        vec![
            combo("Empty combo", Vec::new()),
            combo("Grouped combo", vec![group(vec![row("Apple")])]),
            list("Empty list", Vec::new()),
            list("Grouped list", vec![group(vec![row("Red")]), row("Blue")]),
            node(UIA_ButtonControlTypeId, "Options", Vec::new()),
            menu("Print"),
        ],
    );
    with_windows(vec![window, menu("Paste")], |session| {
        assert_eq!(names(session, Some("Empty combo"), true), [""; 0]);
        assert_eq!(names(session, Some("Grouped combo"), true), ["Apple"]);
        assert_eq!(names(session, Some("Empty list"), false), [""; 0]);
        assert_eq!(names(session, Some("Grouped list"), false), ["Red", "Blue"]);
        // A menu button's or context menu's items may be in either popup.
        assert_eq!(names(session, Some("Options"), false), ["Print", "Paste"]);
        assert_eq!(names(session, None, false), ["Print", "Paste"]);
    });
}
