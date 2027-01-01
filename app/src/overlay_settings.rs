//! Device-local overlay preferences and the Windows foreground hotkey owner.
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::{Path, PathBuf}, time::{Duration, SystemTime, UNIX_EPOCH}};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Renderer { #[default] Auto, Native, Vulkan }
impl Renderer {
    fn label(self) -> &'static str { match self { Self::Auto=>"Auto",Self::Native=>"Native",Self::Vulkan=>"Vulkan" } }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Appearance { opacity:f32, scale_percent:u16, position:Option<[f32;2]>, compact:bool }
impl Default for Appearance {
    fn default()->Self {Self{opacity:1.,scale_percent:100,position:None,compact:false}}
}
impl Appearance {
    fn valid(&self)->bool { (0.35..=1.).contains(&self.opacity)&&(60..=250).contains(&self.scale_percent)&&self.position.is_none_or(|p|p.iter().all(|v|(0. ..=32768.).contains(v))) }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    version: u8,
    enabled: bool,
    overlay: String,
    mouse: String,
    renderers: BTreeMap<String, Renderer>,
    appearance:BTreeMap<String, Appearance>,
}
impl Default for Settings {
    fn default() -> Self { Self { version:1, enabled:true, overlay:"Alt+D".into(), mouse:"Alt+I".into(), renderers: BTreeMap::new(),appearance:BTreeMap::new() } }
}
fn file(root:&Path)->PathBuf { root.join("overlay-hotkeys-v1.json") }
fn load(root:&Path)->Settings {
    std::fs::read(file(root)).ok().filter(|b|b.len()<=16*1024)
        .and_then(|b|serde_json::from_slice::<Settings>(&b).ok())
        .filter(|s|s.validate().is_ok()).unwrap_or_default()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chord { mods:u32, vk:u32 }
fn parse(text:&str)->Result<Chord,String>{
    let mut mods=0;
    let mut parts=text.split('+').peekable();
    while let Some(p)=parts.next() {
        let p=p.trim().to_ascii_uppercase();
        if parts.peek().is_some() {
            let bit=match p.as_str() {"ALT"=>1,"CTRL"|"CONTROL"=>2,"SHIFT"=>4,_=>return Err("Use Ctrl, Alt or Shift.".into())};
            if mods&bit!=0 {return Err("Duplicate modifier.".into());}
            mods|=bit;
        } else {
            let function=p.strip_prefix('F').and_then(|n|n.parse::<u32>().ok()).filter(|n|(1..=24).contains(n));
            let vk=if let Some(n)=function {0x70+n-1} else if mods!=0 && p.len()==1 && p.as_bytes()[0].is_ascii_alphanumeric() {p.as_bytes()[0] as u32} else {return Err("Use a modified letter or digit, or F1–F24.".into())};
            return Ok(Chord{mods,vk});
        }
    }
    Err("Empty shortcut.".into())
}
impl Chord {
    fn name(self)->String {
        let mut s=String::new();
        for (bit,label) in [(2,"Ctrl+"),(1,"Alt+"),(4,"Shift+")] {if self.mods&bit!=0{s.push_str(label);}}
        if (0x70..=0x87).contains(&self.vk) { s.push_str(&format!("F{}",self.vk-0x70+1)); }
        else {s.push(char::from_u32(self.vk).unwrap());}
        s
    }
}
impl Settings {
    fn validate(&self)->Result<[Chord;2],String> {
        if self.version!=1{return Err("Unsupported settings version".into());} if !self.appearance.values().all(Appearance::valid){return Err("Invalid overlay appearance".into());}
        let a=parse(&self.overlay)?; let b=parse(&self.mouse)?;
        if a==b {return Err("Overlay and mouse shortcuts must be different.".into());}
        Ok([a,b])
    }
}
/// Capability sidecar opts a compatible plugin into host-owned actions.
/// Old plugins continue using their existing controls.
#[derive(Clone, Deserialize)]
pub struct Capability { version:u8, renderers:Vec<Renderer>, default:Renderer, #[serde(default)] appearance:Vec<String> }
impl Capability {
    fn valid(&self)->bool { self.version==1 && !self.renderers.is_empty() && self.renderers.len()<=2 && self.renderers.iter().all(|v|*v!=Renderer::Auto) && self.renderers.contains(&self.default) && self.appearance.iter().all(|v|matches!(v.as_str(),"opacity"|"scale"|"position"|"compact")) }
    fn effective(&self,choice:Renderer)->Renderer { if self.renderers.contains(&choice) {choice} else {self.default} }
}
pub fn capability(p:&crate::plugins::Installed)->Option<Capability> {
    let path=p.dir.join("buddy-overlay-v1.json");
    let meta=path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len()>4096 {return None;}
    serde_json::from_slice::<Capability>(&std::fs::read(path).ok()?).ok().filter(Capability::valid)
}
#[derive(Default)]
pub struct Panel { capture:Option<usize>, error:Option<String> }
impl Panel {
    pub fn cancel(&mut self){self.capture=None;self.error=None;}
    // Capture physical input before the host's shortcuts can consume F7 etc.
    pub fn raw(&mut self,root:&Path,input:&mut egui::RawInput)->bool {
        let Some(target)=self.capture else {return false;};
        if !input.focused {self.capture=None; return false;}
        let key=input.events.iter().find_map(|e|if let egui::Event::Key{key,physical_key,pressed:true,repeat:false,modifiers,..}=e {
            Some((physical_key.unwrap_or(*key),*modifiers))
        }else{None});
        input.events.retain(|e|!matches!(e,egui::Event::Key{..}|egui::Event::Text(_)|egui::Event::Paste(_)|egui::Event::Copy|egui::Event::Cut));
        if let Some((key,m))=key {
            if key==egui::Key::Escape {self.capture=None;self.error=None;return true;}
            let mut s=String::new();
            if m.ctrl{s.push_str("Ctrl+");} if m.alt{s.push_str("Alt+");} if m.shift{s.push_str("Shift+");}
            s.push_str(key.name());
            let mut next=load(root);
            let result=(||->Result<(),String>{
                if m.mac_cmd {return Err("Use Ctrl, Alt or Shift.".into());}
                let chord=parse(&s)?;
                if target==0{next.overlay=chord.name()}else{next.mouse=chord.name()}
                let keys=next.validate()?;
                #[cfg(windows)]
                { windows::check(keys)?; }
                #[cfg(not(windows))] let _=keys;
                crate::atomic_json(&file(root),&next).map_err(|e|format!("Could not save: {e}"))
            })();
            match result{Ok(())=>{self.capture=None;self.error=None},Err(e)=>self.error=Some(e)}
        }
        true
    }
    pub fn show(&mut self,ui:&mut egui::Ui,root:&Path,installed:&[crate::plugins::Installed],active:Option<&str>,status:Option<String>){
        let mut s=load(root); let before=s.clone();
        let supported=installed.iter().filter_map(|p|capability(p).map(|c|(p,c))).collect::<Vec<_>>();
        let current=active.and_then(|id|supported.iter().find(|(p,_)|p.manifest.id==id)).or_else(||supported.first());
        ui.group(|ui|{
            ui.horizontal_wrapped(|ui|{
                ui.strong("Overlay");
                ui.checkbox(&mut s.enabled,"Enabled");
                for (idx,label,value) in [(0,"Show / hide",&s.overlay),(1,"Mouse",&s.mouse)] {
                    ui.small(label);
                    let listening=self.capture==Some(idx);
                    if ui.selectable_label(listening,if listening {"Press keys"}else{value}).clicked() {
                        self.capture=(!listening).then_some(idx);self.error=None;
                    }
                }
            });
            if let Some((p,c))=current {
                let mut selected=s.renderers.get(&p.manifest.id).copied().unwrap_or_default();let mode=&mut selected;
                if *mode!=Renderer::Auto && !c.renderers.contains(mode){*mode=Renderer::Auto;}
                ui.horizontal_wrapped(|ui|{
                    ui.small(format!("{} renderer",p.manifest.name));
                    egui::ComboBox::from_id_salt("buddy_overlay_backend").selected_text(if *mode==Renderer::Auto {format!("Auto ({})",c.default.label())}else{mode.label().into()})
                        .show_ui(ui,|ui|{
                            for v in [Renderer::Auto,Renderer::Native,Renderer::Vulkan] {ui.add_enabled_ui(v==Renderer::Auto||c.renderers.contains(&v),|ui|{ui.selectable_value(mode,v,v.label());});}
                        });
                    s.renderers.insert(p.manifest.id.clone(),*mode); for (other,cap) in supported.iter().filter(|(other,_)|other.manifest.id!=p.manifest.id){
                        ui.small(format!("{}:",other.manifest.name));
                        let choice=s.renderers.entry(other.manifest.id.clone()).or_default();
                        let resolved=cap.effective(*choice);
                        egui::ComboBox::from_id_salt(("buddy_overlay_backend",&other.manifest.id)).selected_text(if *choice==Renderer::Auto{format!("Auto ({})",resolved.label())}else{choice.label().into()}).show_ui(ui,|ui|{
                            for v in [Renderer::Auto,Renderer::Native,Renderer::Vulkan] {ui.add_enabled_ui(v==Renderer::Auto||cap.renderers.contains(&v),|ui|{ui.selectable_value(choice,v,v.label());});}
                        });
                    }
                });
            } else {ui.small("No installed plugin advertises shared overlay controls yet.");}
            if supported.iter().any(|(_,cap)|!cap.appearance.is_empty()){
                egui::CollapsingHeader::new("Appearance").id_salt("buddy_overlay_appearance").show(ui,|ui|{
                    for (p,cap) in &supported {
                        if cap.appearance.is_empty(){continue;}
                        ui.label(&p.manifest.name);
                        let a=s.appearance.entry(p.manifest.id.clone()).or_default();
                        let has=|name:&str|cap.appearance.iter().any(|v|v==name);
                        ui.horizontal_wrapped(|ui|{
                            if has("opacity"){ui.add(egui::Slider::new(&mut a.opacity,0.35..=1.).text("Opacity"));}
                            if has("scale"){ui.add(egui::Slider::new(&mut a.scale_percent,60..=250).suffix("%").text("Scale"));}
                            if has("compact"){ui.checkbox(&mut a.compact,"Compact");}
                        });
                        if has("position"){ui.horizontal_wrapped(|ui|{
                            if let Some(mut pos)=a.position {
                                ui.add(egui::DragValue::new(&mut pos[0]).range(0. ..=32768.).prefix("X "));
                                ui.add(egui::DragValue::new(&mut pos[1]).range(0. ..=32768.).prefix("Y "));
                                a.position=Some(pos);
                                if ui.button("Reset position").clicked(){a.position=None;}
                            }else if ui.button("Custom position").clicked(){a.position=Some([30.,70.]);}
                        });}
                    }
                });
            }
            if let Some(e)=self.error.as_ref(){ui.colored_label(egui::Color32::LIGHT_RED,e);}
            if let Some(s)=status.as_ref(){ui.weak(s);}
            if self.capture.is_some(){ui.weak("Escape cancels · use physical keyboard");}
        });
        if s!=before {
            if let Err(e)=crate::atomic_json(&file(root),&s){self.error=Some(format!("Could not save: {e}"));}
        }
    }
}

#[derive(Clone, Debug, Serialize)]
struct Actions { version:u8, session:String, seq:u64, expires_unix_ms:u64, enabled:bool, overlay_toggles:u64, mouse_toggles:u64, visible:bool, interactive:bool, foreground:bool, renderer:Renderer }
impl Actions {
    fn set_enabled(&mut self, enabled:bool) {
        if enabled != self.enabled { self.enabled=enabled; self.visible=enabled; self.interactive=false; }
    }
    fn focus(&mut self, foreground:bool) { self.foreground=foreground; if !foreground { self.interactive=false; } }
    fn toggle(&mut self, mouse:bool) {
        if !self.enabled || !self.foreground { return; }
        if mouse { self.mouse_toggles+=1; self.visible=true; self.interactive=!self.interactive; }
        else { self.overlay_toggles+=1; self.visible=!self.visible; if !self.visible {self.interactive=false;} }
    }
}
#[derive(Deserialize)]
struct Report { version:u8, session:String, seq:u64, updated_unix_ms:u64, state:String, renderer:Renderer, detail:String }
fn status_report(path:&Path,a:&Actions,now:u64)->Option<String>{
    let meta=path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len()>4096 {return None;}
    let r:Report=serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if r.version!=1||r.session!=a.session||r.seq>a.seq||r.renderer!=a.renderer||r.updated_unix_ms>now.saturating_add(1000)||now.saturating_sub(r.updated_unix_ms)>3000{return None;}
    let label=match r.state.as_str(){"ready"=>"HUD ready","waiting"=>"HUD waiting","stale"=>"HUD stale","error"=>"HUD error",_=>return None};
    let detail:String=r.detail.chars().filter(|c|!c.is_control()).take(120).collect();
    Some(if detail.is_empty(){label.into()}else{format!("{label}: {detail}")})
}
fn now_ms()->u64{SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64}
#[cfg(windows)]
pub struct Session {
    stop:std::sync::Arc<std::sync::atomic::AtomicBool>,
    status:std::sync::Arc<std::sync::Mutex<String>>,
    worker:Option<std::thread::JoinHandle<()>>,
    _dir:tempfile::TempDir,
}
#[cfg(not(windows))]
pub struct Session;
impl Session{
    pub fn attach(p:&crate::plugins::Installed,root:&Path,cmd:&mut std::process::Command)->anyhow::Result<Option<Self>>{
        // Opt-in is Windows-only until another platform implements the foreground router.
        if !cfg!(windows){return Ok(None);}
        let Some(cap)=capability(p) else{return Ok(None);};
        // An adapter with an explicit sidecar consumes preferences on every platform.
        if !file(root).exists(){crate::atomic_json(&file(root),&Settings::default())?;}
        cmd.env("BUDDY_OVERLAY_SETTINGS_V1",file(root));
        #[cfg(not(windows))] {return Ok(None);}
        #[cfg(windows)] {
            let names=crate::game_watch::names(p);
            if names.is_empty(){return Ok(None);}
            let dir=tempfile::Builder::new().prefix("overlay-session-").tempdir_in(root)?;
            let session=dir.path().file_name().unwrap().to_string_lossy().to_string();
            let path=dir.path().join("actions.json");
            let prefs=load(root); let renderer=cap.effective(prefs.renderers.get(&p.manifest.id).copied().unwrap_or_default());
            let actions=Actions{version:1,session:session.clone(),seq:0,expires_unix_ms:0,enabled:prefs.enabled,overlay_toggles:0,mouse_toggles:0,visible:prefs.enabled,interactive:false,foreground:false,renderer};
            crate::atomic_json(&path,&actions)?;
            cmd.env("BUDDY_OVERLAY_ACTIONS_V1",&path).env("BUDDY_OVERLAY_SESSION_V1",&session).env("BUDDY_OVERLAY_STATUS_V1",dir.path().join("status.json"));
            let stop=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let status=std::sync::Arc::new(std::sync::Mutex::new("Overlay shortcuts ready".to_string()));
            let worker={let stop=stop.clone();let status=status.clone();let root=root.to_path_buf();let plugin=p.manifest.id.clone(); std::thread::spawn(move||windows::run(root,path,names,plugin,cap,actions,stop,status))};
            Ok(Some(Self{stop,status,worker:Some(worker),_dir:dir}))
        }
    }
    pub fn status(&self)->String {
        #[cfg(windows)] {return self.status.lock().map(|s|s.clone()).unwrap_or_default();}
        #[cfg(not(windows))] {"Platform adapter".into()}
    }
}
#[cfg(windows)]
impl Drop for Session{fn drop(&mut self){self.stop.store(true,std::sync::atomic::Ordering::Release);if let Some(w)=self.worker.take(){let _=w.join();}}}
#[cfg(windows)]
mod windows {
    use super::*;
    use std::{sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}},time::Instant};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess,QueryFullProcessImageNameW,PROCESS_QUERY_LIMITED_INFORMATION},
        UI::{Input::KeyboardAndMouse::{RegisterHotKey,UnregisterHotKey},WindowsAndMessaging::{GetForegroundWindow,GetWindowThreadProcessId,PeekMessageW,MSG,PM_REMOVE,PM_NOREMOVE,WM_HOTKEY}},
    };
    const ID:i32=0xB700; const NO_REPEAT:u32=0x4000;
    struct Registration{active:[bool;2]}
    impl Registration{
        fn new(keys:[Chord;2])->(Self,Vec<usize>){
            let mut failed=vec![];
            let active=std::array::from_fn(|i| {
                let ok=unsafe{RegisterHotKey(std::ptr::null_mut(),ID+i as i32,keys[i].mods|NO_REPEAT,keys[i].vk)!=0};
                if !ok{failed.push(i);} ok
            }); (Self{active},failed)
        }
    }
    impl Drop for Registration{fn drop(&mut self){for (i,yes) in self.active.into_iter().enumerate(){if yes {unsafe{UnregisterHotKey(std::ptr::null_mut(),ID+i as i32);}}}}}
    pub fn check(keys:[Chord;2])->Result<(),String>{let (_r,failed)=Registration::new(keys);if failed.is_empty(){Ok(())}else{Err("Shortcut unavailable (already registered by Windows or another app).".into())}}
    fn foreground(names:&[String])->bool{
        unsafe{
            let hwnd=GetForegroundWindow();if hwnd.is_null(){return false;}
            let mut pid=0;GetWindowThreadProcessId(hwnd,&mut pid);if pid==0{return false;}
            let process=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,0,pid);if process.is_null(){return false;}
            let mut b=[0u16;1024];let mut len=b.len() as u32;
            let ok=QueryFullProcessImageNameW(process,0,b.as_mut_ptr(),&mut len)!=0;CloseHandle(process);
            ok && String::from_utf16_lossy(&b[..len as usize]).rsplit(['\\','/']).next().is_some_and(|s|names.iter().any(|n|n.eq_ignore_ascii_case(s)))
        }
    }
    pub fn run(root:PathBuf,path:PathBuf,names:Vec<String>,plugin:String,cap:Capability,mut a:Actions,stop:Arc<AtomicBool>,status:Arc<Mutex<String>>){
        let mut msg:MSG=unsafe{std::mem::zeroed()};
        unsafe{PeekMessageW(&mut msg,std::ptr::null_mut(),0,0,PM_NOREMOVE);}
        let mut prefs=load(&root);
        let mut registration=None;
        let mut refresh=Instant::now();
        let mut tick=Instant::now();
        let mut last_focus=false;
        let mut focused=false;
        let mut dirty=true; let mut shortcut_status=String::new(); let mut retry=Instant::now(); let mut had_failed=false;
        while !stop.load(Ordering::Acquire){
            let now=Instant::now();
            if now>=refresh {
                let next=load(&root);if next!=prefs {prefs=next;registration=None;dirty=true;had_failed=false;}
                let renderer=cap.effective(prefs.renderers.get(&plugin).copied().unwrap_or_default());if a.renderer!=renderer{a.renderer=renderer;dirty=true;}
                refresh=now+Duration::from_millis(200);
                focused=foreground(&names);
            }
            if focused!=last_focus{registration=None;dirty=true;last_focus=focused;had_failed=false;a.focus(focused);}
            if focused && prefs.enabled && had_failed && now>=retry {registration=None;} if focused && prefs.enabled && registration.is_none(){
                let (r,failed)=Registration::new(prefs.validate().expect("loaded validated prefs"));
                shortcut_status=if failed.is_empty(){"Overlay shortcuts active in game".into()} else {"A shortcut is reserved by Windows or another app; rebind it.".into()};
                had_failed=!failed.is_empty();retry=now+Duration::from_secs(1);registration=Some(r);
            }
            if !focused || !prefs.enabled {registration=None;shortcut_status.clear();}
            if a.enabled!=prefs.enabled{a.set_enabled(prefs.enabled);dirty=true;}
            while unsafe{PeekMessageW(&mut msg,std::ptr::null_mut(),WM_HOTKEY,WM_HOTKEY,PM_REMOVE)}!=0 {
                // Check the foreground again at delivery (a focus change between polls must not fire).
                if registration.is_some() && prefs.enabled && foreground(&names){
                    match msg.wParam as i32 {ID=>{a.toggle(false);dirty=true;},x if x==ID+1=>{a.toggle(true);dirty=true;},_=>{}}
                }
            }
            if dirty || now>=tick{
                a.seq+=1;a.expires_unix_ms=if focused {now_ms()+2000}else{0};
                if let Err(e)=crate::atomic_json(&path,&a){*status.lock().unwrap_or_else(|e|e.into_inner())=format!("Overlay transport: {e}");}
                tick=now+Duration::from_millis(500);dirty=false;
                let report=if !a.enabled {"HUD disabled".into()}else{status_report(&path.with_file_name("status.json"),&a,now_ms()).unwrap_or_else(||"HUD awaiting renderer status".into())};
                *status.lock().unwrap_or_else(|e|e.into_inner())=if had_failed&&!shortcut_status.is_empty(){format!("{report} · {shortcut_status}")}else{report};
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn shortcut_validation(){assert_eq!(parse("shift+ctrl+k").unwrap().name(),"Ctrl+Shift+K");assert!(parse("A").is_err());assert!(parse("Win+A").is_err());assert!(parse("Ctrl+Ctrl+A").is_err());assert!(parse("F24").is_ok());let mut s=Settings::default();s.mouse=s.overlay.clone();assert!(s.validate().is_err());}
    #[test]fn capability_requires_real_backend(){let c=Capability{version:1,renderers:vec![Renderer::Native],default:Renderer::Native,appearance:vec![]};assert!(c.valid());assert_eq!(c.effective(Renderer::Vulkan),Renderer::Native);}
    #[test]fn lifecycle_absolute_state_is_independent_of_telemetry() {
        let mut a=Actions{version:1,session:"test".into(),seq:0,expires_unix_ms:0,enabled:true,overlay_toggles:0,mouse_toggles:0,visible:true,interactive:false,foreground:false,renderer:Renderer::Native};
        a.toggle(false);assert!(a.visible,"unfocused game cannot toggle");
        a.focus(true);a.toggle(false);assert!(!a.visible);
        a.toggle(true);assert!(a.visible&&a.interactive);
        a.focus(false);assert!(a.visible&&!a.interactive);
        a.focus(true);assert!(a.visible&&!a.interactive);
        a.set_enabled(false);assert!(!a.visible&&!a.interactive);a.toggle(true);assert!(!a.visible);
        a.set_enabled(true);assert!(a.visible&&!a.interactive);
        let d=tempfile::tempdir().unwrap();let path=d.path().join("status.json");
        let mut r=serde_json::json!({"version":1,"session":"test","seq":0,"updated_unix_ms":1000,"state":"waiting","renderer":"native","detail":"Awaiting telemetry"});
        crate::atomic_json(&path,&r).unwrap();assert_eq!(status_report(&path,&a,1200).as_deref(),Some("HUD waiting: Awaiting telemetry"));
        assert_eq!(status_report(&path,&a,5000),None);
        r["session"]="old-session".into();crate::atomic_json(&path,&r).unwrap();assert_eq!(status_report(&path,&a,1200),None);
    }
    #[test]fn settings_roundtrip(){let d=tempfile::tempdir().unwrap();let mut s=Settings::default();s.overlay="Ctrl+F8".into();s.enabled=false;crate::atomic_json(&file(d.path()),&s).unwrap();assert_eq!(load(d.path()),s);}

    #[test] fn compact_panel_renders_supported_and_unavailable_options(){
        let d=tempfile::tempdir().unwrap();
        let plugin=crate::plugins::Installed{dir:d.path().into(),manifest:serde_json::from_value(serde_json::json!({"id":"ravenswatch","name":"Ravenswatch","version":"0.8.0","api":1,"target":"x","entrypoint":"test.exe","game_processes":["buddy-overlay-impossible-fixture.exe"]})).unwrap()};
        std::fs::write(d.path().join("buddy-overlay-v1.json"),r#"{"version":1,"renderers":["native"],"default":"native"}"#).unwrap();
        let context=egui::Context::default();let mut panel=Panel::default();let mut height=0.;
        let _=context.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(720.,412.))),..Default::default()},|ctx|{
            egui::CentralPanel::default().show(ctx,|ui|{let before=ui.cursor().min.y;panel.show(ui,d.path(),std::slice::from_ref(&plugin),Some("ravenswatch"),None);height=ui.cursor().min.y-before;});
        });
        assert!(height>0. && height<125.,"overlay block height {height}");
    }
    #[cfg(windows)]
    #[test] fn isolated_session_envelope_and_focus_guard(){
        let d=tempfile::tempdir().unwrap();
        let plugin=crate::plugins::Installed{dir:d.path().into(),manifest:serde_json::from_value(serde_json::json!({"id":"ravenswatch","name":"Ravenswatch","version":"0.8.0","api":1,"target":"x","entrypoint":"test.exe","game_processes":["buddy-overlay-impossible-fixture.exe"]})).unwrap()};
        let mut cmd=std::process::Command::new("not-executed.exe");
        assert!(Session::attach(&plugin,d.path(),&mut cmd).unwrap().is_none(),"old plugins must not get intercepted");
        std::fs::write(d.path().join("buddy-overlay-v1.json"),r#"{"version":1,"renderers":["native"],"default":"native"}"#).unwrap();
        let session=Session::attach(&plugin,d.path(),&mut cmd).unwrap().unwrap();
        let value=|key:&str|cmd.get_envs().find_map(|(k,v)|(k==key).then_some(v).flatten()).unwrap().to_os_string();
        let path=PathBuf::from(value("BUDDY_OVERLAY_ACTIONS_V1"));
        assert!(path.starts_with(d.path()));
        let session_id=value("BUDDY_OVERLAY_SESSION_V1").to_string_lossy().to_string();
        std::thread::sleep(Duration::from_millis(250));
        let a:serde_json::Value=serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(a["session"],session_id);assert_eq!(a["version"],1);assert_eq!(a["overlay_toggles"],0);assert_eq!(a["expires_unix_ms"],0,"unrelated foreground must not grant action lease");
        assert_eq!(std::path::PathBuf::from(value("BUDDY_OVERLAY_SETTINGS_V1")),file(d.path()));
        drop(session); assert!(!path.exists(),"session-scoped file removed after worker exits");
    }

}