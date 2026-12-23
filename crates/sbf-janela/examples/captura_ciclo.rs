//! Capturas da tela Ciclo com o ciclo fictício da demonstração.
//!
//! `SBF_CENA=ciclo|provada|cego|provadas|flutuante|seguinte|ajustar-vigia|sem-dono|
//!  decidir-faixa|decidir-empate|decidir-certeiros|decidir-fim SBF_TEMA=salvia-claro SBF_TAM=1440x900
//!  SBF_CAPTURA=/caminho/x.png xvfb-run -a -s "-screen 0 2000x1200x24" \
//!  cargo run -p sbf-janela --example captura_ciclo`

#[path = "comum/png.rs"]
mod png;

use std::path::PathBuf;

use bancada_casca::Casca;
use bancada_casca::eframe;
use bancada_casca::egui;
use sbf_janela::planejamento_ficticio::{HOJE_DO_CICLO, PlanejamentoFicticio};
use sbf_janela::{AppSbf, EstadoDaBarra, Janela, RondaFicticia};
use sbf_planejamento::{
    Alteracao, Autor, Competencia, Data, EstadoDoVigia, IdOcorrencia, Motivo, Planejamento,
};

use crate::png::salvar_png;

struct App {
    casca: Casca<AppSbf>,
    cena: String,
    saida: PathBuf,
    quadros: u32,
    pedida: bool,
    /// A pergunta de empate, para a cena que começa por ela.
    empate: Option<String>,
}

/// Três vigias voltam a rascunho: é a estreia, com os certeiros em pacote.
fn voltar_a_rascunho(plan: &mut PlanejamentoFicticio) {
    for r in ["rec_agua", "rec_internet", "rec_celular"] {
        let Ok(listas) = plan.vigias(r) else {
            continue;
        };
        for mut lista in listas {
            for v in &mut lista.vigias {
                v.estado = EstadoDoVigia::Rascunho;
            }
            lista.vigias.truncate(1);
            let alteracao = Alteracao::DefinirVigias {
                recorrente: r.into(),
                desde: lista.desde,
                vigias: Some(lista.vigias),
            };
            if let Err(e) = plan.aplicar(alteracao, Autor::Usuario) {
                eprintln!("não deu para preparar a cena: {e}");
            }
        }
    }
}

fn id(recorrente: &str, mes: u8) -> IdOcorrencia {
    IdOcorrencia {
        recorrente: recorrente.into(),
        competencia: Competencia {
            ano: if mes == 12 { 2026 } else { 2027 },
            mes,
        },
        parcela: None,
    }
}

impl App {
    fn arrumar(&mut self) {
        let mut janela = self.casca.app.janela();
        let c = &mut janela.controle;
        match (self.quadros, self.cena.as_str()) {
            (2, "ciclo") => c.selecionada = Some(id("rec_internet", 12)),
            (2, "provada") => c.selecionada = Some(id("rec_musica", 12)),
            (2, "flutuante") => c.ciclo.prova_aberta = true,
            (2, "cego") => c.selecionada = Some(id("rec_fatura", 1)),
            (2, "provadas") => {
                let p = c.preferencias();
                let mut p = p;
                p.recolhidos = vec!["p:Essencial".into(), "p:Assinaturas".into()];
                c.aplicar_preferencias(&p);
            }
            (2, "seguinte") => {
                c.navegador.proximo();
            }
            (2, "ajustar-vigia") => {
                c.selecionada = Some(id("rec_energia", 12));
                c.ciclo.ajustar_vigia = Some("rec_energia".into());
            }
            (2, "decidir-faixa" | "decidir-certeiros" | "decidir-fim") => {
                janela.abrir_decidir(None);
            }
            (2, "decidir-empate") => janela.abrir_decidir(self.empate.clone()),
            _ => {}
        }
    }
}

impl eframe::App for App {
    /// A cena do fim responde tudo pelo teclado, como o usuário faria.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, entrada: &mut egui::RawInput) {
        if self.cena != "decidir-fim" {
            return;
        }
        let tecla = match self.quadros {
            5 | 9 | 21 => egui::Key::Num1,
            13 | 17 => egui::Key::Num4,
            _ => return,
        };
        for pressed in [true, false] {
            entrada.events.push(egui::Event::Key {
                key: tecla,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        sbf_janela::lugares::quadro(&mut self.casca, ui);
        self.quadros += 1;
        if self.quadros == 2 && self.cena == "sem-dono" {
            bancada_casca::abrir(ui.ctx(), "sem-dono");
        }
        let ctx = ui.ctx().clone();
        ctx.request_repaint();
        self.arrumar();
        if self.quadros >= 36 && !self.pedida {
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
    let cena = var("SBF_CENA", "ciclo");
    let tema = var("SBF_TEMA", sbf_janela::tema::TEMA_PADRAO);
    let tam = var("SBF_TAM", "1440x900");
    let (largura, altura) = tam
        .split_once('x')
        .and_then(|(l, a)| Some((l.parse::<f32>().ok()?, a.parse::<f32>().ok()?)))
        .unwrap_or((1440.0, 900.0));
    let saida = PathBuf::from(var("SBF_CAPTURA", &format!("ciclo-{cena}.png")));
    let (consulta, comandos) = sbf_janela::demonstracao::nova();
    let mut janela = Janela::nova();
    let hoje = Data::de_iso(HOJE_DO_CICLO).expect("data");
    janela.hoje_do_ciclo = Some(hoje);
    let mut plan = PlanejamentoFicticio::do_ciclo(hoje);
    if cena == "decidir-certeiros" {
        voltar_a_rascunho(&mut plan);
    }
    let empate = plan.perguntas(hoje).ok().and_then(|v| {
        v.into_iter()
            .find(|p| p.motivo == Motivo::Empate)
            .map(|p| p.id)
    });
    janela.ligar_planejamento(Box::new(plan));
    janela.ligar_ronda(Box::new(RondaFicticia::de_demonstracao(hoje)));
    let barra = EstadoDaBarra {
        inventario: "Modo demonstração · dados fictícios".to_owned(),
        selo: Some("Demonstração · dados fictícios".to_owned()),
        ..Default::default()
    };
    let app = AppSbf::novo(janela, Box::new(consulta), Box::new(comandos), barra);
    let mut config = sbf_janela::config_da_casca();
    config.tema_inicial = tema.clone();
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
        empate,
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
