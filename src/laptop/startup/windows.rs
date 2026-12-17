//! Use the scheduler's create-only operation and separate executable/argument
//! fields, not a shell, a password, or a task that runs under SYSTEM.

use super::rollback;
use anyhow::{Context as _, Result, ensure};
use std::{io, path::Path, ptr::null_mut};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, SCHED_E_TASK_NOT_RUNNING, VARIANT_FALSE},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            TaskScheduler::{
                IExecAction, ILogonTrigger, IRegisteredTask, ITaskFolder, ITaskService,
                TASK_ACTION_EXEC, TASK_CREATE, TASK_DONT_ADD_PRINCIPAL_ACE,
                TASK_LOGON_INTERACTIVE_TOKEN, TASK_RUNLEVEL_HIGHEST, TASK_TRIGGER_LOGON,
                TaskScheduler,
            },
            Variant::VARIANT,
        },
    },
    core::{BSTR, Interface, PCWSTR},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Authorization::ConvertSidToStringSidW};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(super) struct Job {
    name: BSTR,
    binary: BSTR,
    arguments: BSTR,
    sid: BSTR,
    service: ITaskService,
    folder: ITaskFolder,
    // Release the COM interfaces above before uninitializing this thread.
    _apartment: Apartment,
}

pub(super) fn job(id: &str, binary: &str) -> Result<Option<Job>> {
    // ExecAction expands environment variables and $(ArgN) even without a shell.
    ensure!(
        Path::new(binary).is_absolute() && !binary.contains('%') && !binary.contains("$("),
        "unsafe Wire worker path"
    );
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let apartment = Apartment;
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
            .context("Windows Task Scheduler is unavailable; omit --persist")?;
        let empty = VARIANT::default();
        service
            .Connect(&empty, &empty, &empty, &empty)
            .context("start Windows Task Scheduler or join without --persist")?;
        let folder = service.GetFolder(&BSTR::from("\\"))?;
        Ok(Some(Job {
            name: format!("basedef-wire-{id}").into(),
            binary: binary.into(),
            arguments: format!("internal-wire-run {id}").into(),
            sid: current_sid()?,
            service,
            folder,
            _apartment: apartment,
        }))
    }
}

impl Job {
    pub(super) fn install(&self) -> Result<()> {
        unsafe {
            let definition = self.service.NewTask(0)?;
            let principal = definition.Principal()?;
            principal.SetUserId(&self.sid)?;
            principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
            principal.SetRunLevel(TASK_RUNLEVEL_HIGHEST)?;
            let trigger: ILogonTrigger =
                definition.Triggers()?.Create(TASK_TRIGGER_LOGON)?.cast()?;
            trigger.SetUserId(&self.sid)?;
            let action: IExecAction = definition.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
            action.SetId(&self.name)?;
            action.SetPath(&self.binary)?;
            action.SetArguments(&self.arguments)?;

            // Defaults stop tasks after 72 hours or when a laptop is unplugged.
            let settings = definition.Settings()?;
            settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
            settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE)?;
            settings.SetStopIfGoingOnBatteries(VARIANT_FALSE)?;
            settings.SetRestartInterval(&BSTR::from("PT1M"))?;
            settings.SetRestartCount(3)?;

            // Only administrators and SYSTEM can change this elevated task.
            let empty = VARIANT::default();
            let task = self
                .folder
                .RegisterTaskDefinition(
                    &self.name,
                    &definition,
                    TASK_CREATE.0 | TASK_DONT_ADD_PRINCIPAL_ACE.0,
                    &empty,
                    &empty,
                    TASK_LOGON_INTERACTIVE_TOKEN,
                    &VARIANT::from("O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)"),
                )
                .with_context(|| format!("creating Windows logon task {}", self.name))?;
            if let Err(err) = task.Run(&empty) {
                return Err(rollback(err.into(), self.delete(&task)))
                    .with_context(|| format!("starting Windows logon task {}", self.name));
            }
        }
        Ok(())
    }

    pub(super) fn installed(&self) -> Result<bool> {
        Ok(self.lookup()?.is_some_and(|(_, enabled)| enabled))
    }

    pub(super) fn remove(&self) -> Result<()> {
        if let Some((task, _)) = self.lookup()? {
            self.delete(&task)?;
        }
        Ok(())
    }

    fn lookup(&self) -> Result<Option<(IRegisteredTask, bool)>> {
        unsafe {
            let task = match self.folder.GetTask(&self.name) {
                Ok(task) => task,
                Err(err) if err.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(None),
                Err(err) => return Err(err.into()),
            };
            let definition = task.Definition()?;
            let actions = definition.Actions()?;
            let triggers = definition.Triggers()?;
            let (mut n, mut m) = (0, 0);
            actions.Count(&mut n)?;
            triggers.Count(&mut m)?;
            ensure!(n == 1 && m == 1, "conflicting Windows task {}", self.name);

            let action: IExecAction = actions.get_Item(1)?.cast()?;
            let (mut id, mut path, mut args) = (BSTR::new(), BSTR::new(), BSTR::new());
            action.Id(&mut id)?;
            action.Path(&mut path)?;
            action.Arguments(&mut args)?;
            let principal = definition.Principal()?;
            let trigger: ILogonTrigger = triggers.get_Item(1)?.cast()?;
            let (mut owner, mut user) = (BSTR::new(), BSTR::new());
            principal.UserId(&mut owner)?;
            trigger.UserId(&mut user)?;
            let mut logon = Default::default();
            let mut level = Default::default();
            principal.LogonType(&mut logon)?;
            principal.RunLevel(&mut level)?;
            // Scheduler can resolve stored SIDs back to account names.
            let same_user = if owner == self.sid && user == self.sid {
                true
            } else {
                let account = format!(
                    "{}\\{}",
                    self.service.ConnectedDomain()?,
                    self.service.ConnectedUser()?
                );
                (owner == self.sid || owner == account) && (user == self.sid || user == account)
            };
            ensure!(
                id == self.name
                    && path == self.binary
                    && args == self.arguments
                    && same_user
                    && logon == TASK_LOGON_INTERACTIVE_TOKEN
                    && level == TASK_RUNLEVEL_HIGHEST,
                "refusing to manage modified or foreign Windows task {}",
                self.name
            );
            let mut enabled = VARIANT_FALSE;
            trigger.Enabled(&mut enabled)?;
            let active = enabled.as_bool() && task.Enabled()?.as_bool();
            Ok(Some((task, active)))
        }
    }

    fn delete(&self, task: &IRegisteredTask) -> Result<()> {
        unsafe {
            task.SetEnabled(VARIANT_FALSE)?;
            if let Err(err) = task.Stop(0)
                && err.code() != SCHED_E_TASK_NOT_RUNNING
            {
                return Err(err.into());
            }
            self.folder.DeleteTask(&self.name, 0)?;
        }
        Ok(())
    }
}

fn current_sid() -> io::Result<BSTR> {
    // Bind both the trigger and principal to the actual token, not USERNAME.
    crate::state::windows::with_user(|sid| unsafe {
        let mut text = null_mut();
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let sid = BSTR::from_wide(PCWSTR(text).as_wide());
        LocalFree(text.cast());
        Ok(sid)
    })
}
