//! A **Oficina** (spec 19, §6): onde os vigias enxergam (as fontes) e como eles procuram (os
//! vigias), mais os atalhos para o que só se abre quando algo muda.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText, Sense, Ui, vec2};
use sbf_planejamento::{
    Data, EstadoDoVigia, IdOcorrencia, Natureza, Planejamento, Procura, Quem, Vigia, vigentes,
};
use sbf_worker::estado::EstadoDaFonte;

use crate::ciclo::{self, LinhaDoCiclo, Luz};
use crate::ciclo_ui;
use crate::tema;

/// A porta da Oficina para o que o worker sabe das fontes.
pub trait FontesDaOficina {
    /// O estado de cada fonte, pelo id (`pluggy`, `gmail:<id>`, `celular`...).
    fn fontes(&self) -> BTreeMap<String, EstadoDaFonte>;

    /// Pede ao worker que colete já.
    ///
    /// # Errors
    /// O pedido não pôde ser gravado.
    fn pedir_coleta(&self) -> Result<(), String>;
}

/// As fontes do worker local: `worker-estado.json` na pasta de dados.
#[derive(Debug)]
pub struct FontesDoWorker {
    pub pasta: PathBuf,
}

impl FontesDaOficina for FontesDoWorker {
    fn fontes(&self) -> BTreeMap<String, EstadoDaFonte> {
        sbf_worker::estado::fontes(&self.pasta)
    }

    fn pedir_coleta(&self) -> Result<(), String> {
        sbf_worker::estado::pedir_coleta(&self.pasta).map_err(|e| e.to_string())
    }
}

/// As fontes inventadas da demonstração: três em dia e uma parada há oito dias.
#[derive(Debug)]
pub struct FontesFicticias {
    agora: i64,
}

impl FontesFicticias {
    /// `agora` em segundos unix: as idades das fontes contam a partir dele.
    pub fn novas(agora: i64) -> Self {
        Self { agora }
    }
}

impl FontesDaOficina for FontesFicticias {
    fn fontes(&self) -> BTreeMap<String, EstadoDaFonte> {
        let ha = |horas: i64| Some(self.agora - horas * 3600);
        let boa = |horas| EstadoDaFonte {
            ultima_boa: ha(horas),
            dado_ate: ha(horas),
            ..Default::default()
        };
        BTreeMap::from([
            ("pluggy:Banco Horizonte".to_owned(), boa(2)),
            (
                "pluggy:Banco Lume".to_owned(),
                EstadoDaFonte {
                    ultima_boa: ha(2),
                    dado_ate: ha(8 * 24),
                    ..Default::default()
                },
            ),
            ("gmail:pessoal".to_owned(), boa(2)),
            ("celular".to_owned(), boa(49)),
        ])
    }

    fn pedir_coleta(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Uma fonte pronta para mostrar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinhaDeFonte {
    pub nome: String,
    pub situacao: String,
    /// Parada ou nunca coletada: os vigias não enxergam por ela.
    pub cega: bool,
}

/// O nome que a pessoa reconhece.
pub fn nome_da_fonte(id: &str) -> String {
    match id.split_once(':') {
        Some(("pluggy", conta)) => conta.to_owned(),
        Some(("gmail", conta)) => format!("E-mail ({conta})"),
        _ => match id {
            "pluggy" => "Bancos (Pluggy)".to_owned(),
            "telegram" => "Telegram".to_owned(),
            "celular" => "Celular".to_owned(),
            "nuvem" => "Nuvem".to_owned(),
            outro => outro.to_owned(),
        },
    }
}

/// Sem novidade há mais que isto, a fonte está cega.
const HORAS_PARA_CEGAR: i64 = 30;

fn ha_quanto(segundos: i64) -> String {
    let h = segundos.max(0) / 3600;
    match h {
        0 => "há menos de 1 h".to_owned(),
        1..=47 => format!("há {h} h"),
        _ => format!("há {} dias", h / 24),
    }
}

/// A frase de uma fonte. O celular só manda quando chega comprovante: o silêncio dele não é
/// falha.
pub fn linha_da_fonte(id: &str, e: &EstadoDaFonte, agora: i64) -> LinhaDeFonte {
    let nome = nome_da_fonte(id);
    let dado = e.dado_ate.or(e.ultima_boa);
    let (situacao, cega) = match (e.ultimo_erro.as_deref(), dado) {
        (Some("autorizacao"), _) => (
            "Sem autorização: a coleta está suspensa até a credencial mudar.".to_owned(),
            true,
        ),
        (erro, None) => (
            match erro {
                Some(_) => "Nunca coletou: a última tentativa falhou.".to_owned(),
                None => "Ainda não coletou.".to_owned(),
            },
            true,
        ),
        (erro, Some(d)) => {
            let idade = agora - d;
            let parada = id != "celular" && idade > HORAS_PARA_CEGAR * 3600;
            let mut texto = if parada {
                format!(
                    "Sem dado novo {}: os vigias estão cegos aqui.",
                    ha_quanto(idade)
                )
            } else if id == "celular" {
                format!("Último comprovante {}.", ha_quanto(idade))
            } else {
                format!("Coletado {}.", ha_quanto(idade))
            };
            if erro.is_some() {
                texto.push_str(&format!(" {} falha(s) seguida(s).", e.falhas_seguidas));
            }
            (texto, parada || erro.is_some())
        }
    };
    LinhaDeFonte {
        nome,
        situacao,
        cega,
    }
}

fn quem_em_palavras(q: &Quem) -> String {
    let preenchido = |t: &Option<String>| t.clone().filter(|t| !t.trim().is_empty());
    preenchido(&q.nome)
        .or_else(|| preenchido(&q.texto))
        // O CPF ou CNPJ do vigia nunca vai à tela.
        .unwrap_or_else(|| "um documento (CPF ou CNPJ) cadastrado".to_owned())
}

/// O que o vigia procura, em uma frase.
pub fn frase_do_vigia(v: &Vigia, natureza: Natureza) -> String {
    let mut s = match &v.procura {
        Procura::Banco { quem, .. } => {
            let o_que = if natureza == Natureza::Entrada {
                "Crédito de"
            } else {
                "Débito para"
            };
            format!("{o_que} {}", quem_em_palavras(quem))
        }
        Procura::Documento { tipo, quem } => format!(
            "{} de {}",
            tipo.as_deref().map_or("Documento".to_owned(), |t| {
                let mut c = t.chars();
                c.next()
                    .map(|p| p.to_uppercase().chain(c).collect())
                    .unwrap_or_default()
            }),
            quem_em_palavras(quem)
        ),
    };
    if let Some(f) = v.faixa {
        s.push_str(&format!(
            ", de {} a {}",
            ciclo::reais(f.de),
            ciclo::reais(f.ate)
        ));
    }
    if v.estado == EstadoDoVigia::Rascunho {
        s.push_str(" (rascunho: ainda não age)");
    }
    s
}

/// Um compromisso e o que procura a prova dele.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinhaDeVigia {
    pub id: IdOcorrencia,
    pub nome: String,
    pub frases: Vec<String>,
    pub banco: Luz,
}

/// Um compromisso por linha, na ordem do Ciclo.
pub fn linhas_dos_vigias(plan: &dyn Planejamento, linhas: &[LinhaDoCiclo]) -> Vec<LinhaDeVigia> {
    let mut vistos = std::collections::HashSet::new();
    linhas
        .iter()
        .filter(|l| !l.suprimida && vistos.insert(l.id.recorrente.clone()))
        .map(|l| {
            let todos = plan.vigias(&l.id.recorrente).unwrap_or_default();
            let natureza = match l.fluxo {
                ciclo::Fluxo::Entrada => Natureza::Entrada,
                _ => Natureza::Saida,
            };
            LinhaDeVigia {
                id: l.id.clone(),
                nome: l.nome.clone(),
                frases: vigentes(&todos, &l.id.recorrente, l.id.competencia)
                    .iter()
                    .map(|v| frase_do_vigia(v, natureza))
                    .collect(),
                banco: l.banco,
            }
        })
        .collect()
}

/// O que a Oficina guarda entre quadros.
#[derive(Default)]
pub struct Oficina {
    porta: Option<Box<dyn FontesDaOficina>>,
    lidas: Option<(Instant, BTreeMap<String, EstadoDaFonte>)>,
    vigias: Option<(u64, Data, Vec<LinhaDeVigia>)>,
    aviso: Option<String>,
}

impl std::fmt::Debug for Oficina {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Oficina")
            .field("ligada", &self.porta.is_some())
            .finish_non_exhaustive()
    }
}

/// De quanto em quanto tempo o arquivo de estado é relido.
const RELEITURA: Duration = Duration::from_secs(3);

impl Oficina {
    /// Há quem colete?
    pub fn ligada(&self) -> bool {
        self.porta.is_some()
    }

    pub fn ligar(&mut self, porta: Box<dyn FontesDaOficina>) {
        self.porta = Some(porta);
        self.lidas = None;
    }

    /// Pede a coleta e guarda o que responder à pessoa.
    pub fn coletar(&mut self) -> Result<(), String> {
        let r = match &self.porta {
            Some(p) => p.pedir_coleta(),
            None => Err("Não há worker ligado a esta janela.".to_owned()),
        };
        self.aviso = Some(match &r {
            Ok(()) => "Coleta pedida. O worker começa em instantes.".to_owned(),
            Err(e) => format!("Não deu para pedir a coleta: {e}"),
        });
        self.lidas = None;
        r
    }

    fn fontes(&mut self) -> &BTreeMap<String, EstadoDaFonte> {
        if self
            .lidas
            .as_ref()
            .is_none_or(|(t, _)| t.elapsed() >= RELEITURA)
        {
            let lidas = self.porta.as_ref().map(|p| p.fontes()).unwrap_or_default();
            self.lidas = Some((Instant::now(), lidas));
        }
        // Acabou de ser preenchido.
        &self
            .lidas
            .get_or_insert_with(|| (Instant::now(), BTreeMap::new()))
            .1
    }

    /// Os vigias, relidos quando o planejamento muda. `linhas` só é chamado nesse caso.
    pub(crate) fn vigias(
        &mut self,
        plan: &dyn Planejamento,
        geracao: u64,
        hoje: Data,
        linhas: impl FnOnce() -> Vec<LinhaDoCiclo>,
    ) -> &[LinhaDeVigia] {
        if self
            .vigias
            .as_ref()
            .is_none_or(|(g, d, _)| (*g, *d) != (geracao, hoje))
        {
            self.vigias = Some((geracao, hoje, linhas_dos_vigias(plan, &linhas())));
        }
        self.vigias.as_ref().map_or(&[], |(_, _, v)| v.as_slice())
    }
}

fn agora_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// Uma linha com luz, título, explicação e um botão opcional à direita. Devolve o clique.
fn item(ui: &mut Ui, luz: Luz, titulo: &str, texto: &str, botao: Option<&str>) -> bool {
    let p = tema::paleta(ui.ctx());
    let mut clicado = false;
    ui.separator();
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(24.0, 40.0), Sense::hover());
        ciclo_ui::luz(ui.painter(), r.center(), luz, &p);
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 110.0).max(120.0));
            ui.label(
                RichText::new(titulo)
                    .family(tema::familia_forte())
                    .size(16.0),
            );
            ui.label(RichText::new(texto).color(p.tinta_suave));
        });
        if let Some(b) = botao {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                clicado = ui
                    .button(b)
                    .on_hover_text(format!("{b}: {titulo}"))
                    .clicked();
            });
        }
    });
    clicado
}

fn secao(ui: &mut Ui, titulo: &str) {
    ui.add_space(18.0);
    ui.label(
        RichText::new(titulo)
            .family(tema::familia_forte())
            .size(18.0),
    );
}

/// Uma fila de atalhos: rótulo e rota.
fn atalhos(ui: &mut Ui, itens: &[(&str, String)]) {
    ui.horizontal_wrapped(|ui| {
        for (rotulo, rota) in itens {
            if ui
                .add(egui::Button::new(*rotulo).min_size(vec2(0.0, 34.0)))
                .clicked()
            {
                bancada_casca::abrir(ui.ctx(), rota.clone());
            }
        }
    });
}

/// As fontes, os vigias e os atalhos. Devolve o compromisso que a pessoa quer ajustar.
pub(crate) fn desenhar(
    ui: &mut Ui,
    oficina: &mut Oficina,
    vigias: Option<&[LinhaDeVigia]>,
) -> Option<IdOcorrencia> {
    let p = tema::paleta(ui.ctx());
    ui.label(
        RichText::new("Oficina")
            .family(tema::familia_serifa())
            .size(40.0),
    );
    ui.label(
        RichText::new("Onde os vigias enxergam e como procuram. Venha aqui quando algo mudar.")
            .color(p.tinta_suave),
    );

    secao(ui, "Fontes");
    let agora = agora_unix();
    let linhas: Vec<LinhaDeFonte> = oficina
        .fontes()
        .iter()
        .map(|(id, e)| linha_da_fonte(id, e, agora))
        .collect();
    if linhas.is_empty() {
        ui.label(RichText::new("Nenhuma fonte coletou ainda.").color(p.tinta_suave));
    }
    let mut coletar = false;
    for f in &linhas {
        let luz = if f.cega {
            Luz::Cega { dias: None }
        } else {
            Luz::Achou
        };
        coletar |= item(ui, luz, &f.nome, &f.situacao, Some("Coletar"));
    }
    ui.separator();
    if ui.button("Coletar agora").clicked() || coletar {
        let _ = oficina.coletar();
    }
    if let Some(a) = &oficina.aviso {
        ui.label(RichText::new(a).color(p.tinta_suave));
    }

    secao(ui, "Vigias");
    let mut ajustar = None;
    match vigias {
        None => {
            ui.label(RichText::new("O planejamento não está ligado.").color(p.tinta_suave));
        }
        Some(v) => {
            for l in v {
                let texto = if l.frases.is_empty() {
                    "Sem vigia".to_owned()
                } else {
                    l.frases.join(" · ")
                };
                if item(ui, l.banco, &l.nome, &texto, Some("Ajustar")) {
                    ajustar = Some(l.id.clone());
                }
            }
        }
    }

    secao(ui, "Regras e fontes");
    atalhos(
        ui,
        &[
            (
                "Padrões de reconhecimento",
                crate::regras_ui::ROTA.to_owned(),
            ),
            ("Conexões", "conexoes".to_owned()),
            ("Roteiros", "roteiros".to_owned()),
            ("Coletas", rota_de(sbf_inventario::consulta::Area::Coletas)),
            ("Contas do planejamento", crate::contas_ui::ROTA.to_owned()),
        ],
    );
    secao(ui, "Acervo");
    let mut acervo: Vec<(&str, String)> = vec![("Caixa de entrada", "caixa".to_owned())];
    acervo.extend(
        crate::areas::AREAS_DO_INVENTARIO
            .iter()
            .filter(|a| **a != sbf_inventario::consulta::Area::Coletas)
            .map(|a| (crate::areas::rotulo_da_area(*a), rota_de(*a))),
    );
    acervo.push((
        "Sincronização",
        rota_de(sbf_inventario::consulta::Area::Sincronizacao),
    ));
    acervo.push(("Perguntar", "perguntar".to_owned()));
    acervo.push(("Pontos de atenção", "pontos".to_owned()));
    atalhos(ui, &acervo);
    ajustar
}

impl crate::janela::Janela {
    pub(crate) fn oficina_ui(&mut self, ui: &mut Ui) {
        let hoje = self.hoje_do_controle();
        let geracao = self.controle.geracao();
        let mut oficina = std::mem::take(&mut self.oficina);
        let vigias = self.planejamento.as_ref().map(|pl| {
            oficina
                .vigias(pl.0.as_ref(), geracao, hoje, || self.linhas_de_agora())
                .to_vec()
        });
        let ajustar = desenhar(ui, &mut oficina, vigias.as_deref());
        self.oficina = oficina;
        if let Some(id) = ajustar {
            self.abrir_no_ciclo(ui.ctx(), id);
        }
    }
}

fn rota_de(a: sbf_inventario::consulta::Area) -> String {
    crate::navegacao::Destino::Area(a).rota()
}

#[cfg(test)]
mod testes {
    use super::*;
    use sbf_planejamento::Faixa;

    const AGORA: i64 = 1_800_000_000;

    fn boa(horas: i64) -> EstadoDaFonte {
        EstadoDaFonte {
            ultima_boa: Some(AGORA - horas * 3600),
            ..Default::default()
        }
    }

    #[test]
    fn a_fonte_parada_fica_cega_com_os_dias() {
        let ok = linha_da_fonte("pluggy:Banco Exemplo", &boa(2), AGORA);
        assert_eq!(ok.nome, "Banco Exemplo");
        assert!(!ok.cega, "{}", ok.situacao);
        assert!(!linha_da_fonte("gmail:a", &boa(30), AGORA).cega);
        let parada = linha_da_fonte("gmail:a", &boa(8 * 24), AGORA);
        assert!(parada.cega);
        assert!(parada.situacao.contains("há 8 dias"), "{}", parada.situacao);
        // A API respondeu agora, mas o banco parado manda o dado velho.
        let banco = EstadoDaFonte {
            dado_ate: Some(AGORA - 4 * 24 * 3600),
            ..boa(1)
        };
        assert!(linha_da_fonte("pluggy:X", &banco, AGORA).cega);
        // O celular quieto não é falha.
        assert!(!linha_da_fonte("celular", &boa(20 * 24), AGORA).cega);
    }

    #[test]
    fn falta_de_autorizacao_e_nunca_coletada_sao_ditas() {
        let sem = EstadoDaFonte {
            ultimo_erro: Some("autorizacao".into()),
            ..boa(1)
        };
        let l = linha_da_fonte("pluggy", &sem, AGORA);
        assert!(l.cega && l.situacao.contains("suspensa"));
        assert!(linha_da_fonte("telegram", &EstadoDaFonte::default(), AGORA).cega);
    }

    #[test]
    fn a_frase_do_vigia_nunca_mostra_o_documento() {
        let mut v = Vigia {
            id: "v1".into(),
            estado: EstadoDoVigia::Rascunho,
            procura: Procura::Banco {
                conta: None,
                quem: Quem {
                    texto: None,
                    nome: None,
                    doc: Some("12345678000190".into()),
                },
            },
            faixa: Some(Faixa {
                de: sbf_planejamento::Centavos(1000),
                ate: sbf_planejamento::Centavos(2000),
            }),
        };
        let f = frase_do_vigia(&v, Natureza::Saida);
        assert!(!f.contains("12345678"), "{f}");
        assert!(f.starts_with("Débito para um documento"), "{f}");
        assert!(
            f.contains("de R$ 10,00 a R$ 20,00") && f.contains("rascunho"),
            "{f}"
        );
        v.procura = Procura::Documento {
            tipo: Some("boleto".into()),
            quem: Quem {
                texto: None,
                nome: Some("Energia Exemplo".into()),
                doc: None,
            },
        };
        v.faixa = None;
        v.estado = EstadoDoVigia::Ativo;
        assert_eq!(
            frase_do_vigia(&v, Natureza::Saida),
            "Boleto de Energia Exemplo"
        );
    }

    #[test]
    fn sem_porta_coletar_diz_por_que() {
        let mut o = Oficina::default();
        assert!(o.coletar().is_err());
        o.ligar(Box::new(FontesFicticias::novas(AGORA)));
        assert_eq!(o.coletar(), Ok(()));
        assert_eq!(o.fontes().len(), 4);
    }
}
