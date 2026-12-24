//! A releitura em segundo plano, de ponta a ponta com SQLite de verdade: o worker escreve em
//! `inventario.sqlite` por outra conexão e a thread do desenho não vai ao banco por isso.

use std::time::{Duration, Instant};

use bancada_casca::Casca;
use rusqlite::Connection;
use sbf_janela::lugares;
use sbf_janela::{AppSbf, EstadoDaBarra, Janela};

fn cofre_ficticio() -> tempfile::TempDir {
    let pasta = tempfile::tempdir().expect("cofre");
    let caminho = pasta.path().join("inventario.sqlite");
    let mut inventario = sbf_inventario::banco::Inventario::abrir(&caminho).expect("inventário");
    inventario
        .migrar(pasta.path().join("copia.sqlite"))
        .expect("migrar");
    pasta
}

fn escrever_como_o_worker(cofre: &std::path::Path, n: u32) {
    let c = Connection::open(cofre.join("inventario.sqlite")).expect("abrir");
    c.execute(
        "INSERT INTO fonte (id, tipo, descricao) VALUES (?1, 'conexao', 'ficticia')",
        [format!("ficticia-{n}")],
    )
    .expect("fonte");
}

struct Palco {
    ctx: egui::Context,
    casca: Casca<AppSbf>,
    tempo: f64,
}

impl Palco {
    fn quadro(&mut self) {
        self.tempo += 0.1;
        let entrada = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 900.0),
            )),
            time: Some(self.tempo),
            ..Default::default()
        };
        let casca = &mut self.casca;
        let mut saida = self.ctx.run_ui(entrada, |ui| lugares::quadro(casca, ui));
        saida.textures_delta.clear();
    }

    fn idas_ao_banco(&self) -> u64 {
        self.casca
            .app
            .janela()
            .faltas_do_cache()
            .values()
            .sum::<u64>()
    }
}

/// O worker grava; os quadros seguintes não leem nada do banco na thread do desenho (a tela
/// segue com o que tinha), e a thread da releitura traz o resto. Conta idas ao banco, não tempo.
#[test]
fn escrita_do_worker_nao_faz_o_desenho_reler_o_banco() {
    let cofre = cofre_ficticio();
    let caminho = cofre.path().join("inventario.sqlite");
    let consulta = sbf_inventario::leitor::LeitorSqlite::abrir(&caminho).expect("leitor");
    let comandos = sbf_inventario::banco::Inventario::abrir(&caminho).expect("inventário");
    let mut janela = Janela::nova();
    janela.mudancas =
        sbf_janela::mudancas::Mudancas::default().com_intervalo(Duration::from_millis(40));
    janela.vigiar_cofre(cofre.path());
    janela.ligar_leitura_de_fundo_do_banco(caminho);
    janela.definir_intervalo_da_releitura(Duration::from_millis(50));
    let app = AppSbf::novo(
        janela,
        Box::new(consulta),
        Box::new(comandos),
        EstadoDaBarra::default(),
    );
    let ctx = egui::Context::default();
    sbf_janela::tema::instalar_fontes(&ctx);
    let casca = Casca::nova(app, sbf_janela::config_da_casca()).expect("temas");
    let mut palco = Palco {
        ctx,
        casca,
        tempo: 0.0,
    };
    for _ in 0..8 {
        palco.quadro();
    }
    let na_abertura = palco.idas_ao_banco();
    assert!(na_abertura > 0, "a abertura lê (contagens, pedaços)");

    // Rajada de escritas do worker, com quadros no meio, até a releitura rodar.
    let limite = Instant::now() + Duration::from_secs(10);
    let mut rajada = 0_u32;
    while palco.casca.app.janela().releituras_comecadas() == 0 && Instant::now() < limite {
        escrever_como_o_worker(cofre.path(), rajada);
        // Sem o quadro de repintura de fora, o vigia só marca a geração: pede-se o quadro aqui.
        std::thread::sleep(Duration::from_millis(30));
        palco.quadro();
        rajada += 1;
    }
    assert!(rajada >= 1);
    assert!(
        palco.casca.app.janela().releituras_comecadas() >= 1,
        "a escrita de fora foi percebida e a releitura começou"
    );
    // Deixa a thread terminar e entrega o resultado.
    let limite = Instant::now() + Duration::from_secs(10);
    while palco.casca.app.janela().releitura_ocupada() && Instant::now() < limite {
        std::thread::sleep(Duration::from_millis(20));
        palco.quadro();
    }
    for _ in 0..4 {
        palco.quadro();
    }
    assert_eq!(
        palco.idas_ao_banco(),
        na_abertura,
        "depois da abertura, o desenho não foi ao banco nenhuma vez"
    );
}
