//! The "OneTaskBar.Native" task that starts this program at sign-in (`shell/LogonTask.cpp`, C# LogonStartup): no delay,
//! this user only, least privilege. Task Scheduler keeps it outside the package's private registry, where a Run value
//! written by this app would stay.

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TASK_VALIDATE_ONLY, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::BSTR;

const TASK: &str = "OneTaskBar.Native";

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `LogonStartup.Definition`: this user's sign-in, least privilege, no delay, on battery too, no time limit.
pub fn definition(user: &str, executable: &str, replace: bool) -> String {
    let folder = executable.rsplit_once('\\').map_or("", |(f, _)| f);
    format!(
        concat!(
            r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">"#,
            "<RegistrationInfo><Source>OneTaskBar.Native.v1|{user}</Source><Description>One TaskBar sign-in startup, managed by the app's automatic startup setting.</Description></RegistrationInfo>",
            "<Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId><Delay>PT0S</Delay></LogonTrigger></Triggers>",
            r#"<Principals><Principal id="CurrentUser"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>"#,
            "<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><AllowHardTerminate>false</AllowHardTerminate>",
            "<StartWhenAvailable>true</StartWhenAvailable><Enabled>true</Enabled><ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
            "<Priority>5</Priority></Settings>",
            r#"<Actions Context="CurrentUser"><Exec><Command>{command}</Command>{arguments}<WorkingDirectory>{folder}</WorkingDirectory></Exec></Actions></Task>"#
        ),
        user = user,
        command = xml(executable),
        arguments = if replace { "<Arguments>--replace</Arguments>" } else { "" },
        folder = xml(folder),
    )
}

fn own_definition(replace: bool) -> Option<String> {
    let user = crate::admin_pipe::current_process_user_sid_string().ok()?;
    let executable = std::env::current_exe().ok()?;
    Some(definition(&user, &executable.to_string_lossy(), replace))
}

fn root() -> windows::core::Result<ITaskFolder> {
    // SAFETY: COM on the caller's apartment; the empty VARIANTs connect to this machine as this user.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

fn register(root: &ITaskFolder, definition: &str, flags: i32) -> windows::core::Result<()> {
    let none = VARIANT::default();
    // SAFETY: a registration (or a check of it) in the root folder.
    unsafe { root.RegisterTask(&BSTR::from(TASK), &BSTR::from(definition), flags, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &none).map(|_| ()) }
        // A check alone (TASK_VALIDATE_ONLY) returns no task: S_OK with a null pointer is still a yes.
        .or_else(|e| if e.code().is_ok() { Ok(()) } else { Err(e) })
}

/// The task is there and on.
pub fn enabled() -> bool {
    let Ok(root) = root() else { return false };
    // SAFETY: plain reads of a registered task.
    unsafe { root.GetTask(&BSTR::from(TASK)).and_then(|t| t.Enabled()).is_ok_and(|on| on.as_bool()) }
}

/// Registers or removes the task for this executable; `replace` starts it as the taskbar. False when Windows refused.
pub fn set(on: bool, replace: bool) -> bool {
    let Ok(root) = root() else { return false };
    let result = if on {
        own_definition(replace).map_or(Err(windows::core::Error::empty()), |d| register(&root, &d, TASK_CREATE_OR_UPDATE.0))
    } else {
        // SAFETY: deletes only our own task, when it is there.
        unsafe {
            match root.GetTask(&BSTR::from(TASK)) {
                Ok(_) => root.DeleteTask(&BSTR::from(TASK), 0),
                Err(_) => Ok(()),
            }
        }
    };
    tracing::info!(on, ok = result.is_ok(), "sign-in task");
    result.is_ok()
}

/// Rewrites an existing task after the taskbar replacement was switched.
pub fn update(replace: bool) {
    if enabled() {
        set(true, replace);
    }
}

/// Asks Task Scheduler to check the definition without registering anything.
pub fn validate(replace: bool) -> bool {
    match (root(), own_definition(replace)) {
        (Ok(root), Some(definition)) => register(&root, &definition, TASK_VALIDATE_ONLY.0).inspect_err(|e| tracing::warn!(code = e.code().0, "sign-in task definition refused")).is_ok(),
        _ => false,
    }
}

const ONCE: &str = "OneTaskBar.Native.Once";

/// A task with no trigger, started only on demand (`Demand`): least privilege, this user.
pub fn demand_definition(user: &str, executable: &str, arguments: &str) -> String {
    on_demand(user, executable, arguments, "LeastPrivilege")
}

/// The same with the user's full rights (`LogonTask::RegisterElevated`): the administrator helper's task.
pub fn elevated_definition(user: &str, executable: &str, arguments: &str) -> String {
    on_demand(user, executable, arguments, "HighestAvailable")
}

fn on_demand(user: &str, executable: &str, arguments: &str, level: &str) -> String {
    let folder = executable.rsplit_once('\\').map_or("", |(f, _)| f);
    format!(
        concat!(
            r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">"#,
            "<RegistrationInfo><Source>OneTaskBar.Native.v1|{user}</Source></RegistrationInfo>",
            r#"<Principals><Principal id="CurrentUser"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{level}</RunLevel></Principal></Principals>"#,
            "<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><AllowStartOnDemand>true</AllowStartOnDemand><Enabled>true</Enabled>",
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>5</Priority></Settings>",
            r#"<Actions Context="CurrentUser"><Exec><Command>{command}</Command><Arguments>{arguments}</Arguments><WorkingDirectory>{folder}</WorkingDirectory></Exec></Actions></Task>"#
        ),
        user = user,
        command = xml(executable),
        arguments = xml(arguments),
        folder = xml(folder),
        level = level,
    )
}

/// Whether the task `name` is registered.
pub fn exists(name: &str) -> bool {
    // SAFETY: a plain lookup.
    root().is_ok_and(|root| unsafe { root.GetTask(&BSTR::from(name)) }.is_ok())
}

/// Starts the task `name` now.
pub fn start(name: &str) -> bool {
    let none = VARIANT::default();
    // SAFETY: starts a registered task of ours.
    root().is_ok_and(|root| unsafe { root.GetTask(&BSTR::from(name)).and_then(|task| task.Run(&none)) }.is_ok())
}

/// Registers `definition` as `name` (create or update).
pub fn put(name: &str, definition: &str) -> bool {
    let none = VARIANT::default();
    // SAFETY: a registration in the root folder.
    root().is_ok_and(|root| unsafe {
        root.RegisterTask(&BSTR::from(name), &BSTR::from(definition), TASK_CREATE_OR_UPDATE.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &none)
    }.is_ok())
}

/// Stops the running instances of `name` and removes it; true when it is gone.
pub fn remove(name: &str) -> bool {
    let Ok(root) = root() else { return false };
    // SAFETY: stops and deletes only the named task, when it is there.
    unsafe {
        match root.GetTask(&BSTR::from(name)) {
            Ok(task) => {
                let _ = task.Stop(0);
                root.DeleteTask(&BSTR::from(name), 0).is_ok()
            }
            Err(_) => true,
        }
    }
}

/// Stops the running instances of `name` without removing it.
pub fn stop(name: &str) {
    if let Ok(root) = root() {
        // SAFETY: stops only the named task.
        let _ = unsafe { root.GetTask(&BSTR::from(name)).and_then(|task| task.Stop(0)) };
    }
}

/// Registers the on-demand task for this executable with `arguments` and starts it once (`RunOnce`): Task Scheduler
/// starts it outside this app's package, where its registry writes are real ones.
pub fn run_once(arguments: &str) -> bool {
    let (Ok(root), Ok(user), Ok(executable)) = (root(), crate::admin_pipe::current_process_user_sid_string(), std::env::current_exe()) else {
        return false;
    };
    let none = VARIANT::default();
    let definition = demand_definition(&user, &executable.to_string_lossy(), arguments);
    // SAFETY: our own on-demand task, registered and started.
    unsafe {
        root.RegisterTask(&BSTR::from(ONCE), &BSTR::from(definition), TASK_CREATE_OR_UPDATE.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &none)
            .and_then(|task| task.Run(&none))
            .is_ok()
    }
}

pub fn remove_once() {
    if let Ok(root) = root() {
        // SAFETY: deletes only our own on-demand task.
        let _ = unsafe { root.DeleteTask(&BSTR::from(ONCE), 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_definition_escapes_paths_and_carries_replace() {
        let text = definition("S-1-5-21-1", r"C:\A&B\OneTaskBarNative.exe", true);
        assert!(text.contains(r"<Command>C:\A&amp;B\OneTaskBarNative.exe</Command>"));
        assert!(text.contains(r"<WorkingDirectory>C:\A&amp;B</WorkingDirectory>"));
        assert!(text.contains("<Arguments>--replace</Arguments>") && text.contains("<Delay>PT0S</Delay>"));
        assert!(!definition("S", r"C:\x.exe", false).contains("<Arguments>"));
        assert!(elevated_definition("S", r"C:\x.exe", "--a").contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(demand_definition("S", r"C:\x.exe", "--a").contains("<RunLevel>LeastPrivilege</RunLevel>"));
    }

    /// Task Scheduler checks the definition; nothing is registered (TASK_VALIDATE_ONLY).
    #[test]
    fn task_scheduler_accepts_the_definition_without_registering() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let before = enabled();
        assert!(validate(false) && validate(true));
        assert_eq!(enabled(), before);
    }
}
