//! Compact Word-style ribbon. The WordCraft session is the source of truth for
//! selection formatting. No formatting is applied until the user picks a value.
use crate::theme;
use eframe::egui::{self, Color32, RichText, Stroke, Ui, vec2};
use serde_json::{Value, json};

pub type Command = (&'static str, Value);
const SIZES: &[f64] = &[8.,9.,10.,10.5,11.,12.,14.,16.,18.,20.,22.,24.,26.,28.,36.,48.,72.];
const COLORS: &[(&str, &str, Color32)] = &[
    ("Чёрный","000000",Color32::BLACK), ("Белый","FFFFFF",Color32::WHITE),
    ("Серый","808080",Color32::GRAY), ("Красный","C00000",Color32::from_rgb(192,0,0)),
    ("Оранжевый","ED7D31",Color32::from_rgb(237,125,49)), ("Жёлтый","FFC000",Color32::from_rgb(255,192,0)),
    ("Зелёный","008000",Color32::from_rgb(0,128,0)), ("Голубой","00B0F0",Color32::from_rgb(0,176,240)),
    ("Синий","0070C0",Color32::from_rgb(0,112,192)), ("Фиолетовый","7030A0",Color32::from_rgb(112,48,160)),
];
const HIGHLIGHTS: &[(&str, &str, Color32)] = &[
    ("Жёлтый","yellow",Color32::YELLOW), ("Салатовый","brightGreen",Color32::GREEN),
    ("Бирюзовый","turquoise",Color32::CYAN), ("Розовый","pink",Color32::from_rgb(255,0,255)),
    ("Красный","red",Color32::RED), ("Синий","blue",Color32::BLUE),
    ("Серый","gray25",Color32::from_gray(192)), ("Зелёный","green",Color32::from_rgb(0,128,0)),
    ("Тёмно-синий","darkBlue",Color32::from_rgb(0,0,128)), ("Тёмная бирюза","teal",Color32::from_rgb(0,128,128)),
    ("Фиолетовый","violet",Color32::from_rgb(128,0,128)), ("Тёмно-красный","darkRed",Color32::from_rgb(128,0,0)),
    ("Оливковый","darkYellow",Color32::from_rgb(128,128,0)), ("Тёмно-серый","gray50",Color32::from_gray(128)),
    ("Чёрный","black",Color32::BLACK),
];

#[derive(Default)]
pub struct Toolbar {
    font: String,
    size: String,
    ruby: String,
    custom_rgb: [u8;3],
    font_filter:String,
}

fn compact(ui: &mut Ui) {
    let style = ui.style_mut();
    style.spacing.item_spacing = vec2(3.0, 4.0);
    style.spacing.button_padding = vec2(5.0, 4.0);
    style.spacing.interact_size = vec2(28.0, 27.0);
    style.wrap_mode = Some(egui::TextWrapMode::Extend);
    style.visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    style.visuals.widgets.hovered.weak_bg_fill = theme::PEACH;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, theme::LINE);
}

fn icon(ui: &mut Ui, face: RichText, name: &str, on: bool) -> egui::Response {
    let face = face.size(16.0).color(if on { theme::ACCENT } else { theme::INK });
    let b = ui.add(egui::Button::new(face).min_size(vec2(29.0, 27.0))
        .selected(on).corner_radius(4));
    b.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), on, name));
    b.on_hover_text(name)
}

// Paint controls whose Unicode glyphs are absent from some Windows fonts.
fn undo_icon(ui:&mut Ui, redo:bool)->bool {
    let name=if redo {"Повторить (Ctrl+Y)"} else {"Отменить (Ctrl+Z)"};
    let b=icon(ui,RichText::new(" "),name,false);
    let c=b.rect.center();
    let dir=if redo {-1.0} else {1.0};
    let point=|x:f32,y:f32| c+vec2(x*dir,y);
    let color=if ui.is_enabled() {theme::INK} else {Color32::from_rgb(153,163,179)};
    let stroke=Stroke::new(1.6_f32,color);
    ui.painter().add(egui::Shape::line(vec![point(-7.,-2.),point(1.,-2.),point(4.,-1.),point(6.,1.),point(6.,4.),point(3.,6.),point(-1.,6.)],stroke));
    ui.painter().line_segment([point(-3.,-6.),point(-7.,-2.)],stroke);
    ui.painter().line_segment([point(-7.,-2.),point(-3.,2.)],stroke);
    b.clicked()
}

fn clear_icon(ui:&mut Ui)->bool {
    let b=icon(ui,RichText::new("A  "),"Очистить форматирование",false);
    let c=b.rect.center()+vec2(4.,4.);
    let p=|x,y| c+vec2(x,y);
    ui.painter().add(egui::Shape::convex_polygon(vec![p(-4.,0.),p(1.,-5.),p(6.,0.),p(1.,5.)],
        Color32::from_rgb(204,105,145),Stroke::new(1_f32,theme::MUTED)));
    b.clicked()
}

fn border_icon(ui:&mut Ui, active:bool)->bool {
    let b=icon(ui,RichText::new("A"),"Рамка вокруг символов",active);
    ui.painter().rect_stroke(egui::Rect::from_center_size(b.rect.center(),vec2(16.0,18.0)),1,
        Stroke::new(1.2_f32,if active {theme::ACCENT}else{theme::INK}),egui::StrokeKind::Inside);
    b.clicked()
}

fn triangle(ui:&Ui, c:egui::Pos2, color:Color32) {
    ui.painter().add(egui::Shape::convex_polygon(vec![c+vec2(-3.3,-1.7),c+vec2(3.3,-1.7),c+vec2(0.,2.6)],color,Stroke::NONE));
}

fn menu_icon<R>(ui:&mut Ui, face:&str, name:&str, circled:bool, body:impl FnOnce(&mut Ui)->R)->egui::Response {
    // Use spaces only to allocate room, then paint the glyph and chevron ourselves.
    let caption=if face.is_empty() {"   "} else if face.len()>1 {"         "} else {"       "};
    let r=ui.menu_button(caption,body).response;
    r.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,ui.is_enabled(),name));
    let color=if name=="Текстовые эффекты" {theme::ACCENT} else {theme::INK};
    let center=r.rect.center();
    if face.is_empty() {
        triangle(ui,center,theme::INK);
    } else {
        let c=center-vec2(4.,0.);
        ui.painter().text(c,egui::Align2::CENTER_CENTER,face,egui::FontId::proportional(14.),color);
        if circled { ui.painter().circle_stroke(c,9.,Stroke::new(1.1_f32,color)); }
        triangle(ui,egui::pos2(r.rect.right()-7.,center.y),theme::INK);
    }
    r.on_hover_text(name)
}

fn flag(state: &Value, key: &str) -> bool { state[key].as_bool().unwrap_or(false) }

fn text_icon(ui: &mut Ui, symbol: &str, name: &str, on: bool) -> bool {
    icon(ui, RichText::new(symbol), name, on).clicked()
}

fn alignment(ui: &mut Ui, name: &str, index: usize, active: bool) -> bool {
    let b = icon(ui, RichText::new(" "), name, active);
    let center = b.rect.center();
    for (i,w) in [15., 10., 15., 10.].into_iter().enumerate() {
        let w = if index == 3 { 15. } else { w };
        let x = match index { 0 | 3 => center.x-7.5, 1 => center.x-w/2., _=>center.x+7.5-w };
        let y = center.y-5.0+i as f32*3.4;
        ui.painter().line_segment([egui::pos2(x,y),egui::pos2(x+w,y)], Stroke::new(1.35_f32, if active { theme::ACCENT } else { theme::INK }));
    }
    b.clicked()
}

fn hex_color(value: Option<&str>, fallback: Color32) -> Color32 {
    value.and_then(|s| u32::from_str_radix(s.trim_start_matches('#'),16).ok())
        .map(|x| Color32::from_rgb((x>>16) as u8,(x>>8) as u8,x as u8)).unwrap_or(fallback)
}

fn palette(ui: &mut Ui, label: &str, choices: &[(&str,&str,Color32)], current: Color32, reset_name: &str, reset: &str, custom: Option<&mut [u8;3]>) -> Option<String> {
    let mut picked = None;
    let name=if reset=="none" {"Цвет выделения текста"} else {"Цвет шрифта"};
    let r = menu_icon(ui,label,name,false, |ui| {
        ui.set_min_width(150.0);
        if ui.button(reset_name).clicked() { picked=Some(reset.to_owned()); ui.close_menu(); }
        ui.separator();
        for row in choices.chunks(5) {
            ui.horizontal(|ui| for (name, value, color) in row {
                let r = ui.add(egui::Button::new(" ").fill(*color)
                    .stroke(Stroke::new(1.0_f32,theme::LINE)).min_size(vec2(24.0,24.0)))
                    .on_hover_text(*name);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button,ui.is_enabled(),*name));
                if r.clicked() { picked=Some((*value).to_owned()); ui.close_menu(); }
            });
        }
        if let Some(rgb)=custom {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Другой цвет");
                ui.color_edit_button_srgb(rgb);
                if ui.button("Применить").clicked() {
                    picked=Some(format!("{:02X}{:02X}{:02X}",rgb[0],rgb[1],rgb[2])); ui.close_menu();
                }
            });
        }
    });
    let bar = egui::Rect::from_center_size(r.rect.center_bottom()-vec2(4.,4.),vec2(16.,3.));
    ui.painter().rect_filled(bar,1,current);
    picked
}

impl Toolbar {
    pub fn show(&mut self, ui: &mut Ui, state: &Value, align: usize, can_undo: bool, can_redo: bool) -> Option<Command> {
        let mut action = None;
        let font = state["font"].as_str().unwrap_or("");
        let size = state["size"].as_f64().map(|n| n.to_string()).unwrap_or_default();
        egui::Frame::new().fill(theme::SOFT).stroke(Stroke::new(1.0_f32,theme::LINE))
            .corner_radius(8).inner_margin(egui::Margin::symmetric(8,5)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            compact(ui);
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(can_undo, |ui| {
                    if undo_icon(ui,false) { action=Some(("edit.undo",json!({}))); }
                });
                ui.add_enabled_ui(can_redo, |ui| {
                    if undo_icon(ui,true) { action=Some(("edit.redo",json!({}))); }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    // Preserve typed text while the box owns keyboard focus; otherwise display
                    // the actual family at the selection, including mixed/empty values.
                    let id=ui.make_persistent_id("ribbon_font_input");
                    if !ui.memory(|m|m.has_focus(id)) { self.font=font.to_owned(); }
                    let f=ui.add(egui::TextEdit::singleline(&mut self.font).id(id)
                        .desired_width(152.).hint_text("Шрифт")).on_hover_text("Шрифт · введите имя и нажмите Enter");
                    f.widget_info(|| { let mut info=egui::WidgetInfo::text_edit(ui.is_enabled(),&self.font,&self.font); info.label=Some("Шрифт".into()); info });
                    if f.lost_focus() && ui.input(|i|i.key_pressed(egui::Key::Enter)) && !self.font.trim().is_empty() {
                        action=Some(("format.font",json!({"name":self.font.trim()})));
                    }
                    let list=egui::ComboBox::from_id_salt("ribbon_fonts").width(18.).height(260.).close_behavior(egui::popup::PopupCloseBehavior::CloseOnClickOutside).selected_text("").show_ui(ui, |ui| {
                        ui.set_min_width(190.);
                        let search=ui.add(egui::TextEdit::singleline(&mut self.font_filter).desired_width(180.).hint_text("Найти шрифт"));
                        search.widget_info(||{ let mut info=egui::WidgetInfo::text_edit(ui.is_enabled(),&self.font_filter,&self.font_filter); info.label=Some("Найти шрифт".into()); info });
                        let filter=self.font_filter.to_lowercase();
                        for family in wordcraft_fonts::FontDb::global().families().into_iter().filter(|family|family.to_lowercase().contains(&filter)) {
                            if ui.selectable_label(font==family,&family).clicked() {
                                action=Some(("format.font",json!({"name":family}))); self.font_filter.clear(); ui.memory_mut(|m|m.close_popup());
                            }
                        }
                    }).response.on_hover_text("Выбрать шрифт из установленных");
                    list.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::ComboBox,ui.is_enabled(),"Выбрать шрифт из установленных"));
                });
                ui.horizontal(|ui| {
                    let id=ui.make_persistent_id("ribbon_size_input");
                    if !ui.memory(|m|m.has_focus(id)) { self.size=size.clone(); }
                    let s=ui.add(egui::TextEdit::singleline(&mut self.size).id(id)
                        .desired_width(44.).hint_text("пт")).on_hover_text("Размер шрифта в пунктах · Enter");
                    s.widget_info(|| { let mut info=egui::WidgetInfo::text_edit(ui.is_enabled(),&self.size,&self.size); info.label=Some("Размер шрифта".into()); info });
                    if s.lost_focus() && ui.input(|i|i.key_pressed(egui::Key::Enter)) {
                        if let Ok(n)=self.size.trim().replace(',',".").parse::<f64>() && n.is_finite() && (1.0..=1638.0).contains(&n) {
                            action=Some(("format.size",json!({"size":n})));
                        }
                    }
                    let list=egui::ComboBox::from_id_salt("ribbon_sizes").width(18.).height(300.).close_behavior(egui::popup::PopupCloseBehavior::CloseOnClickOutside).selected_text("").show_ui(ui, |ui| {
                        ui.set_min_width(148.);
                        egui::Grid::new("editor_size_grid").num_columns(3).spacing(vec2(8.,4.)).show(ui,|ui|{
                            for (i,n) in SIZES.iter().enumerate() {
                                if ui.selectable_label(state["size"].as_f64()==Some(*n),n.to_string()).clicked() {
                                    action=Some(("format.size",json!({"size":n}))); ui.memory_mut(|m|m.close_popup());
                                }
                                if i%3==2 { ui.end_row(); }
                            }
                        });
                    }).response.on_hover_text("Выбрать размер шрифта");
                    list.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::ComboBox,ui.is_enabled(),"Выбрать размер шрифта"));
                });
                for (symbol, tip, id) in [("A⁺","Увеличить шрифт","format.growFont"),("A⁻","Уменьшить шрифт","format.shrinkFont")] {
                    if text_icon(ui,symbol,tip,false) { action=Some((id,json!({}))); }
                }
                menu_icon(ui,"Aa","Изменить регистр",false, |ui| {
                    for (label,mode) in [("Как в предложениях","sentence"),("все строчные","lower"),("ВСЕ ПРОПИСНЫЕ","upper"),("Каждое Слово","title"),("иЗМЕНИТЬ рЕГИСТР","toggle")] {
                        if ui.button(label).clicked() { action=Some(("format.changeCase",json!({"mode":mode}))); ui.close_menu(); }
                    }
                });
                if clear_icon(ui) { action=Some(("format.clear",json!({}))); }
                ui.menu_button("Aᵃ", |ui| {
                    ui.label("Фонетическая подсказка над текстом");
                    ui.add(egui::TextEdit::singleline(&mut self.ruby).desired_width(160.).hint_text("Текст подсказки"));
                    if ui.add_enabled(!self.ruby.trim().is_empty(), egui::Button::new("Применить")).clicked() {
                        action=Some(("format.phonetic",json!({"ruby":self.ruby.trim()}))); ui.close_menu();
                    }
                    if ui.button("Удалить подсказку").clicked() { action=Some(("format.phonetic",json!({"ruby":null}))); ui.close_menu(); }
                }).response.on_hover_text("Фонетическая подсказка");
            });
            ui.horizontal_wrapped(|ui| {
                for (face,tip,id,key) in [
                    (RichText::new("B").strong(),"Жирный (Ctrl+B)","format.bold","bold"),
                    (RichText::new("I").italics(),"Курсив (Ctrl+I)","format.italic","italic"),
                    (RichText::new("U").underline(),"Подчеркнуть (Ctrl+U)","format.underline","underline"),
                ] {
                    if icon(ui,face,tip,flag(state,key)).clicked() { action=Some((id,json!({}))); }
                }
                menu_icon(ui,"","Виды подчёркивания",false,|ui| {
                    for (name,style) in [("Одинарное","single"),("Двойное","double"),("Толстое","thick"),("Пунктирное","dotted"),("Штриховое","dash"),("Волнистое","wave"),("Только слова","words")] {
                        if ui.button(name).clicked() { action=Some(("format.underline",json!({"style":style}))); ui.close_menu(); }
                    }
                    if ui.button("Нет подчёркивания").clicked() { action=Some(("format.underline",json!({"value":false}))); ui.close_menu(); }
                });
                for (face,tip,id,key) in [
                    (RichText::new("ab").strikethrough(),"Зачеркнуть","format.strikethrough","strike"),
                    (RichText::new("x₂"),"Нижний индекс","format.subscript","subscript"),
                    (RichText::new("x²"),"Верхний индекс","format.superscript","superscript")
                ] {
                    if icon(ui,face,tip,flag(state,key)).clicked() { action=Some((id,json!({}))); }
                }
                if border_icon(ui,flag(state,"border")) { action=Some(("format.border",json!({}))); }
                menu_icon(ui,"A","Обрамление одного или двух символов",true,|ui| {
                    for (label,shape) in [("Круг","circle"),("Квадрат","square"),("Треугольник","triangle"),("Ромб","diamond")] {
                        if ui.button(label).clicked() { action=Some(("format.enclose",json!({"shape":shape}))); ui.close_menu(); }
                    }
                    if ui.button("Убрать обрамление").clicked() { action=Some(("format.enclose",json!({"shape":null}))); ui.close_menu(); }
                });
                menu_icon(ui,"A","Текстовые эффекты",false,|ui| {
                    for (label,style) in [("Контур","outlined"),("Полый","hollow"),("Градиент","gradient"),("Тень","shadowed"),("Свечение","glowing"),("Отражение","reflected"),("Закат","sunset")] {
                        if ui.button(label).clicked() { action=Some(("format.textEffects",json!({"style":style}))); ui.close_menu(); }
                    }
                    if ui.button("Убрать эффекты").clicked() { action=Some(("format.textEffects",json!({"clear":true}))); ui.close_menu(); }
                });
                if let Some(color)=palette(ui,"ab",HIGHLIGHTS,hex_color(state["highlight"].as_str(),Color32::YELLOW),"Нет цвета","none",None) {
                    action=Some(("format.highlight",json!({"color":color})));
                }
                if let Some(color)=palette(ui,"A",COLORS,hex_color(state["color"].as_str(),Color32::BLACK),"Автоматически","auto",Some(&mut self.custom_rgb)) {
                    action=Some(("format.color",json!({"color":color})));
                }
                ui.separator();
                for (i,(label,id)) in [("По левому краю","para.alignLeft"),("По центру","para.alignCenter"),("По правому краю","para.alignRight"),("По ширине (текст)","para.justify")].into_iter().enumerate() {
                    if alignment(ui,label,i,align==i) { action=Some((id,json!({}))); }
                }
            });
        });
        action
    }
}
