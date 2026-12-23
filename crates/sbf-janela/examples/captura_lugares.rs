//! Capturas dos quatro lugares e da barra única, com os dados fictícios da demonstração.
//!
//! `SBF_CENA=inicio|dinheiro|movimentacoes|oficina|barra-vazia|barra-paguei|barra-rita|sem-dono|decidir-faixa|cheio SBF_TEMA=salvia-claro SBF_TAM=1440x900
//!  SBF_CAPTURA=/caminho/x.png xvfb-run -a -s "-screen 0 2000x1200x24" \
//!  cargo run -p sbf-janela --example captura_lugares`

#[path = "comum/png.rs"]
mod png;

use std::path::PathBuf;

use bancada_casca::Casca;
use bancada_casca::eframe;
use bancada_casca::egui;
use sbf_janela::planejamento_ficticio::{HOJE_DO_CICLO, PlanejamentoFicticio};
use sbf_janela::{AppSbf, EstadoDaBarra, Janela};
use sbf_planejamento::Data;

use crate::png::salvar_png;

struct App {
    casca: Casca<AppSbf>,
    cena: String,
    saida: PathBuf,
    quadros: u32,
    pedida: bool,
}

impl App {
    fn arrumar(&mut self, ctx: &egui::Context) {
        use sbf_janela::lugares::Lugar;
        match (self.quadros, self.cena.as_str()) {
            (2, "dinheiro") => bancada_casca::abrir(ctx, Lugar::Dinheiro.rota()),
            (2, "movimentacoes") => bancada_casca::abrir(
                ctx,
                sbf_janela::Destino::Area(sbf_inventario::consulta::Area::Movimentacoes).rota(),
            ),
            (2, "oficina") => bancada_casca::abrir(ctx, Lugar::Oficina.rota()),
            (2, "sem-dono") => bancada_casca::abrir(ctx, Lugar::SemDono.rota()),
            (2, "decidir-faixa") => self.casca.app.janela().pedir(sbf_janela::Pedido::Controle(
                sbf_janela::controle_ui::PedidoDoControle::Decidir,
            )),
            (2, "barra-vazia" | "barra-paguei" | "barra-rita") => {
                self.casca.app.barra_unica.abrir();
                self.casca.app.barra_unica.texto = match self.cena.as_str() {
                    "barra-paguei" => "paguei a".into(),
                    "barra-rita" => "pause a assinatura de filmes".into(),
                    _ => String::new(),
                };
            }
            _ => {}
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        sbf_janela::lugares::quadro(&mut self.casca, ui);
        self.quadros += 1;
        let ctx = ui.ctx().clone();
        ctx.request_repaint();
        self.arrumar(&ctx);
        if self.quadros >= 16 && !self.pedida {
            self.pedida = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        let imagem = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = imagem {
            let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            match salvar_png(&self.saida, img.size[0], img.size[1], &rgba) {
                Ok(()) => eprintln!("captura salva em {}", self.saida.display()),
                Err(e) => eprintln!("não deu para salvar a captura: {e}"),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn main() -> std::process::ExitCode {
    let var = |n: &str, d: &str| std::env::var(n).unwrap_or_else(|_| d.to_owned());
    let cena = var("SBF_CENA", "inicio");
    let tema = var("SBF_TEMA", sbf_janela::tema::TEMA_PADRAO);
    let tam = var("SBF_TAM", "1440x900");
    let (largura, altura) = tam
        .split_once('x')
        .and_then(|(l, a)| Some((l.parse::<f32>().ok()?, a.parse::<f32>().ok()?)))
        .unwrap_or((1440.0, 900.0));
    let saida = PathBuf::from(var("SBF_CAPTURA", &format!("lugares-{cena}.png")));
    let (consulta, comandos) = sbf_janela::demonstracao::nova();
    let mut janela = Janela::nova();
    let hoje = Data::de_iso(HOJE_DO_CICLO).expect("data");
    janela.hoje_do_ciclo = Some(hoje);
    let livro = sbf_janela::livro_ficticio::novo();
    janela.ligar_estacao(Box::new(livro.clone()));
    janela.hoje = sbf_janela::livro_ficticio::HOJE.to_owned();
    let agora = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);
    janela
        .oficina
        .ligar(Box::new(sbf_janela::oficina::FontesFicticias::novas(agora)));
    janela.ligar_planejamento(Box::new(if cena.starts_with("cheio") {
        PlanejamentoFicticio::ciclo_cheio(hoje)
    } else {
        PlanejamentoFicticio::do_ciclo(hoje)
    }));
    janela.ligar_ronda(Box::new(sbf_janela::RondaFicticia::de_demonstracao(hoje)));
    let barra = EstadoDaBarra {
        inventario: "Modo demonstração · dados fictícios".to_owned(),
        selo: Some("Demonstração · dados fictícios".to_owned()),
        ..Default::default()
    };
    let consulta = sbf_janela::ConsultaComposta::nova(Box::new(consulta), Some(Box::new(livro)));
    let app = AppSbf::novo(janela, Box::new(consulta), Box::new(comandos), barra);
    let mut config = sbf_janela::config_da_casca();
    config.tema_inicial = tema.clone();
    let mut app = app;
    app.barra_unica
        .rita
        .ligar(Box::new(sbf_janela::rita_barra::RitaFicticia));
    let casca = match Casca::nova(app, config) {
        Ok(mut c) => {
            sbf_janela::lugares::arrumar(&mut c);
            c
        }
        Err(e) => {
            eprintln!("os temas não carregaram: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let app = App {
        casca,
        cena,
        saida,
        quadros: 0,
        pedida: false,
    };
    let opcoes = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Seu Bolso Feliz")
            .with_inner_size([largura, altura]),
        ..Default::default()
    };
    let criar = Box::new(move |cc: &eframe::CreationContext<'_>| {
        sbf_janela::tema::instalar_fontes(&cc.egui_ctx);
        sbf_janela::tema::aplicar(&cc.egui_ctx, &tema);
        Ok(Box::new(app) as Box<dyn eframe::App>)
    });
    match eframe::run_native("Seu Bolso Feliz", opcoes, criar) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("não deu para abrir a janela: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
