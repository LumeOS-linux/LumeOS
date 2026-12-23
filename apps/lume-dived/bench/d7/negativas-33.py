import re
R='apps/lume-dived/src/'
def sub(p,pairs):
    s=open(R+p).read()
    for a,b in pairs:
        assert s.count(a)==1,(p,s.count(a),a[:90]); s=s.replace(a,b)
    open(R+p,'w').write(s)
N='crate::actions::neg'
sub('actions.rs',[
('pub(crate) struct Entered {','thread_local! { pub(crate) static NEG: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }\npub(crate) fn neg(n: u32) -> bool { NEG.get() == n }\npub(crate) struct Entered {'),
('            && !last.moved_on\n','            && !(last.moved_on && !neg(93))\n'),
('aim.presses() == Presses::Opens)','(aim.presses() == Presses::Opens || neg(95) && aim.presses() == Presses::Leaves || neg(94) && aim.presses() == Presses::Adds))'),
('    shared.lock().await.was_pressed(aim)\n','    !neg(62) && shared.lock().await.was_pressed(aim)\n'),
('            return match gone {','            return match gone && !neg(98) {'),
('            Field::Differs(shown) if retried || !replace =>','            Field::Differs(shown) if retried || !replace && !neg(98) =>'),
('.filter(|(_, all)| *all > 1) {','.filter(|(_, all)| *all > 1 && !neg(99)) {'),
('grew > began && grew.elapsed() < STILL_COMING','!neg(102) && grew > began && grew.elapsed() < STILL_COMING'),
('(fewer || typed.contains(&part))','!neg(101) && (fewer || typed.contains(&part))'),
('!typed.is_empty() && is_only_a_mask(s)','!neg(106) && !typed.is_empty() && is_only_a_mask(s)'),
('began.elapsed() < SLOW_APP {','began.elapsed() < SLOW_APP && !neg(108) {'),
('let things = name.split','let things = !neg(109) && name.split'),
('Some(error) if error.starts_with(GONE) =>','Some(error) if !neg(110) && error.starts_with(GONE) =>'),
('stays: if enters {','stays: if enters && !neg(116) {'),
('|| steps.get(i + 1).is_some_and(is_enter);','|| !neg(117) && steps.get(i + 1).is_some_and(is_enter);'),
('fewer |= whole.is_some() ||','fewer |= !neg(118) && whole.is_some() ||'),
('&& (whole.is_some() || empty','&& (!neg(118) && whole.is_some() || empty'),
('saturating_sub(whole.get_or_insert_with(Instant::now).elapsed())','saturating_sub({ let seen = whole.get_or_insert_with(Instant::now).elapsed(); if neg(119) { began.elapsed() } else { seen } })'),
('let open = aimed.in_menu &&','let open = !neg(128) && aimed.in_menu &&'),
('!adds && in_page','!neg(126) && !adds && in_page'),
('if asks_for_a_deed(&name) || name.split(\' \').any(|word| MONEY.contains(&word)) {','if !neg(111) && asks_for_a_deed(&name) || !neg(136) && name.split(\' \').any(|word| MONEY.contains(&word)) {'),
('(wm.popup_window != Some(None) ||','(neg(135) || wm.popup_window != Some(None) ||'),
])
sub('proof.rs',[('        if self.has_lost_sight() {',f'        if self.has_lost_sight() && !{N}(107) {{'),('ABOUT_THE_WAY.iter().any(|beginning| error.starts_with(beginning))',f'ABOUT_THE_WAY.iter().any(|beginning| error.starts_with(beginning) && !({N}(96) && error == crate::daemon::REPEATED_LATER))')])
sub('daemon.rs',[
('        if another_page && another_button() {',f'        if another_page && another_button() && !{N}(103) {{'),
('!sent && beside && !is_another_address(&a, &b)',f'!sent && ({N}(104) && is_another_address(&a, &b) || beside && !is_another_address(&a, &b))'),
('        (*field, on.among) = saw.typed_in',f'        if {N}(105) {{ return; }}\n        (*field, on.among) = saw.typed_in'),
('if self.left.is_empty() && proof::TAKEN',f'if !{N}(127) && self.left.is_empty() && proof::TAKEN'),
('            key.goes_to(field, scene);',f'            if !{N}(113) {{ key.goes_to(field, scene); }}'),
('Step::Keys { .. } if for_text => Some(None),',f'Step::Keys {{ .. }} if for_text && !{N}(114) || {N}(130) => Some(None),'),
('usize::from(for_text)]',f'usize::from(for_text && !{N}(115))]'),


('let shown = || !on.menu &&',f'let shown = || !{N}(134) && !on.menu &&'),
('&& (is_another_product(a, b) ||',f'&& (!{N}(131) && is_another_product(a, b) ||'),
('        let element = element.filter(|_| named || !menu);',f'        let menu = menu && !{N}(128);\n        let element = element.filter(|_| named || !menu);'),
('new != Presses::Adds && !added()',f'{N}(120) || new != Presses::Adds && !added()'),
('name.trim_start_matches(|c: char| !c.is_alphabetic()).starts_with',f'(if {N}(121) {{ name.as_str() }} else {{ name.trim_start_matches(|c: char| !c.is_alphabetic()) }}).starts_with'),
('!(path_of(a) == path_of(b) &&',f'!(!{N}(122) && path_of(a) == path_of(b) &&'),
('on.is_another_step(next) != Some(false) && !does_it_again(here, now)',f'!{N}(125) && ({N}(124) || on.is_another_step(next) != Some(false)) && ({N}(123) || !does_it_again(here, now))'),
('        let blank = on.blank ||',f'        let blank = {N}(90) || on.blank ||'),
('.any(|word| DEEDS.contains(&word))',f'.any(|word| DEEDS.contains(&word) || {N}(91) && ["pag", "compr", "post", "sign", "book", "transf", "assin"].iter().any(|b| word.starts_with(b)))'),
('            Some(Presses::Opens) => another_page || on.passed || on.opener && (on.reopened',f'            Some(Presses::Opens) => !{N}(92) && (another_page || on.passed) || !{N}(129) && on.opener && (on.reopened'),
('            Some(Presses::Leaves) => on.passed,',f'            Some(Presses::Leaves) => !{N}(97) && on.passed || {N}(95) && another_page,'),
('on.is_of_another_thing(next)),',f'{N}(94) && another_page || on.is_of_another_thing(next)),'),
('return self.is_again(next) && !on.is_another_place_for_text(next_on, *sent);',f'return self.is_again(next) && ({N}(100) || !on.is_another_place_for_text(next_on, *sent));'),
('        if on.is_not_in(window) {\n            return false;',f'        if on.is_not_in(window) && !{N}(65) {{\n            return false;'),
('self.sends || self.ran_once.iter().any(|once| matches!(once, Once::Text { .. }))',f'self.sends || !{N}(69) && self.ran_once.iter().any(|once| matches!(once, Once::Text {{ .. }}))'),
('let sends = sends || called(self) || called(next);',f'let sends = sends || !{N}(70) && called(self) || !{N}(71) && called(next);'),
('let on_a_field = on.for_text && !called(self);',f'let on_a_field = on.for_text && !called(self) && !{N}(72);'),
('!on_a_field && as_high()',f'!on_a_field && as_high() && !{N}(68)'),
('        #[tokio::test]\n        async fn a_window_of_the_user_makes_no_click_new()',''.join(f'        #[test] fn neg_{n}() {{ crate::actions::NEG.set({n}); a_window_of_the_user_makes_no_click_new() }}\n' for n in (65,68,69,72,131))+'        #[tokio::test]\n        async fn a_window_of_the_user_makes_no_click_new()'),
])
s=open(R+'daemon.rs').read()
i=s.index('    fn fake_comp_showing('); a='format!("lume-dived-test-{}-{name}", std::process::id())'; j=s.index(a,i); s=s[:j]+'format!("ld-{}-{}-{name}", std::process::id(), crate::actions::NEG.get())'+s[j+len(a):]
s=s.replace('format!("lume-dived-script-{}-{name}", std::process::id())','format!("lds-{}-{}-{name}", std::process::id(), crate::actions::NEG.get())')
open(R+'daemon.rs','w').write(s)
def tests(p,which):
    s=open(R+p).read()
    for n,k,f in which: s+=f'#[test] fn neg_{n}{k}() {{ crate::actions::NEG.set({n}); {f}() }}\n'
    open(R+p,'w').write(s)
tests('daemon/tests/pressed_again.rs',[(90,'','two_seats_in_one_row_are_two_seats'),(91,'','a_word_that_begins_like_a_deed_is_none'),(92,'','what_only_opens_is_pressed_again_after_another_page'),
(93,'','next_is_pressed_on_the_next_page_however_it_is_asked_for'),(94,'','one_thing_goes_into_the_cart_once'),(95,'','a_link_that_does_something_does_it_once'),(96,'','what_was_done_already_ends_no_request'),
(97,'','each_mail_is_put_away'),(99,'','the_same_words_go_wherever_they_were_asked_for'),(100,'','the_same_words_go_wherever_they_were_asked_for'),(103,'','another_button_in_the_same_place_is_another_one'),(104,'','a_text_that_was_sent_by_a_key_or_a_button_is_not_sent_again'),(105,'','a_text_belongs_to_the_field_it_was_typed_in'),(107,'','a_text_that_is_gone_is_told_at_the_end'),(127,'','a_text_that_is_gone_is_told_at_the_end'),*[(n,'','a_text_after_a_click_is_for_the_field_of_that_click') for n in (113,114,115,130)],*[(n,'','a_button_that_added_is_not_another_one_for_its_new_name') for n in (120,121,122)],*[(n,'','the_next_step_of_a_form_has_a_button_of_its_own') for n in (123,124,125,126)]])
H='the_name_of_either_button_holds_the_second_click_back'; G='a_field_that_went_empty_is_not_typed_into_again'
tests('daemon/tests/typing_together.rs',[(62,'','a_button_that_was_pressed_is_known_when_it_is_found_again'),(70,'',H),(71,'',H),(98,'',G),(116,'',G),(118,'',G),(119,'',G),(117,'','the_enter_of_the_next_step_waits_for_the_text_to_stay'),(101,'',G),(102,'',G),(106,'','what_a_field_shows_after_it_took_the_text_is_no_reason_to_type_again'),(108,'','a_short_text_that_comes_late_is_waited_for')])

s=open(R+'actions.rs').read(); i=s.index('    #[test]\n    fn a_text_that_is_gone_is_no_failed_try()')
s=s[:i]+"".join(f"    #[test] fn neg_{n}() {{ NEG.set({n}); {f}() }}\n" for n,f in ((109,'what_a_button_is_comes_from_its_name_and_a_link_says_more'),(110,'a_text_that_is_gone_is_no_failed_try'),(111,'what_a_button_is_comes_from_its_name_and_a_link_says_more'),(136,'what_a_button_is_comes_from_its_name_and_a_link_says_more')))+s[i:]
open(R+'actions.rs','w').write(s)
tests('daemon/tests/menus.rs',[(128,'','an_entry_is_not_what_is_behind_its_menu'),(129,'','an_entry_is_not_what_is_behind_its_menu'),(133,'','an_entry_is_known_by_its_name_and_its_place'),(134,'','an_entry_is_known_by_its_name_and_its_place'),(135,'','a_window_without_the_keyboard_is_no_menu')])

def early(p,sig,which):
    s=open(R+p).read(); i=s.index(sig); assert s.count(sig)==1
    ind=re.match(' *',sig).group()
    s=s[:i]+''.join(f'{ind}#[test] fn neg_{n}() {{ crate::actions::NEG.set({n}); {f}() }}\n' for n,f in which)+s[i:]
    open(R+p,'w').write(s)
sub('daemon.rs',[
('            self.other_ids.extend(self.gone.iter().filter(same)',f'''            let ids = !({N}(140) || {N}(145) && !self.other_ids.is_empty());
            let sized = |old: &&Gone| !{N}(141) || (old.window.width, old.window.height) == (now.width, now.height);
            let titled = |old: &&Gone| !{N}(143) || old.window.title == now.title;
            self.other_ids.extend(self.gone.iter().filter(|_| ids).filter(sized).filter(titled).filter(same)'''),
('&& same_title(&old.window.title, &now.title, false)',f'&& ({N}(142) || same_title(&old.window.title, &now.title, false))'),
('            self.gone.retain(|old| !(old.others.contains(&front.id) && (old.portal || same_program(&old.window, front))));',f'''            if !{N}(151) {{
                self.gone.retain(|old| !((old.others.contains(&front.id) || {N}(152)) && (old.portal && !{N}(153) || {N}(154) || same_program(&old.window, front))));
            }}'''),
('                    on.later.push(new.clone());',f'                    if {N}(155) {{ on.window.clone_from(new); }} else {{ on.later.push(new.clone()); }}'),
('        once.is_in_these_too(&st.other_ids);',f'        if !{N}(144) {{ once.is_in_these_too(&st.other_ids); }}'),
('|| on.menu && next.menu && old.iter()',f'|| (on.menu && next.menu || {N}(146)) && !{N}(147) && old.iter()'),
('let menu_only = |on: &Page| on.right && !on.menu;',f'let menu_only = |on: &Page| on.right && (!on.menu || {N}(148)) && !{N}(133);'),
('    [". Peça de novo", " e peça de novo"].iter()',f'    if {N}(150) {{ return None; }}\n    [". Peça de novo", " e peça de novo"].iter()'),
])
sub('proof.rs',[('(Kind::Type, _) if self.why',f'(Kind::Type, _) if !{N}(149) && self.why')])
W='a_window_that_got_another_id_has_the_same_buttons'
tests('daemon/tests/pressed_again.rs',[(n,'',W) for n in (140,141,142,143,144,145)])
K='an_entry_is_known_by_its_name_and_its_place'
tests('daemon/tests/menus.rs',[(146,'','the_button_of_a_box_is_not_the_entry_that_opened_it'),(146,'b',K),(147,'',K),(148,'',K)])
early('daemon.rs','        #[tokio::test]\n        async fn what_was_done_is_not_asked_for_again_when_claude_goes_away()',[(150,'what_was_done_is_not_asked_for_again_when_claude_goes_away')])
s=open(R+'proof.rs').read(); i=s.index('// M1: a text that its field no longer holds is in doubt'); j=s.rindex('    #[test]\n',0,i)
name=re.search(r'fn (\w+)\(',s[j:]).group(1)
s=s[:j]+f'    #[test] fn neg_149() {{ {N.replace("neg","NEG")}.set(149); {name}() }}\n'+s[j:]; open(R+'proof.rs','w').write(s); print(name)

tests('daemon/tests/pressed_again.rs',[(n,'','the_button_of_the_next_box_is_another_one') for n in (151,153)]+[(n,'','a_button_is_the_same_whatever_comes_to_the_front_meanwhile') for n in (152,154,155)])
