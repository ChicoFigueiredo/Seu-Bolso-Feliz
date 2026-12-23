//! A barra única (spec 19, §6): **Ctrl+K** de qualquer lugar. Ela resolve aqui mesmo lugares,
//! compromissos, "paguei X", telas e ações; o resto vai à Rita. Nada executa sem Enter ou
//! clique.
//!
//! Este arquivo tem o modelo puro ([`itens`]) e o estado; o desenho fica em
//! [`crate::barra_unica_ui`].

use sbf_planejamento::{Centavos, Data, IdOcorrencia};

use crate::ciclo;
use crate::lugares::Lugar;

/// Um compromisso do ciclo, como a barra o enxerga.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compromisso {
    pub id: IdOcorrencia,
    pub nome: String,
    /// Grupo e outros nomes por que se procura.
    pub extra: String,
    /// O que falta pagar.
    pub a_pagar: Centavos,
    pub vencimento: Data,
    pub provado: bool,
    /// Já há pago informado à espera do banco.
    pub informado: bool,
    pub saida: bool,
}

impl Compromisso {
    /// Aceita "paguei": saída ainda sem prova nem pago informado.
    fn a_pagar_ainda(&self) -> bool {
        self.saida && !self.provado && !self.informado
    }
}

/// Tudo o que a barra sabe achar.
#[derive(Debug, Clone, Default)]
pub struct Indice {
    pub compromissos: Vec<Compromisso>,
    /// `(rota, nome)` das telas.
    pub telas: Vec<(String, String)>,
    /// `(id, rótulo)` das ações habilitadas.
    pub acoes: Vec<(String, String)>,
    pub pode_coletar: bool,
    pub tem_rita: bool,
    /// Perguntas esperando o Decidir.
    pub perguntas: usize,
}

/// O que um item faz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alvo {
    Lugar(Lugar),
    Compromisso(IdOcorrencia),
    /// Informar o pagamento. `None`: sem valor previsto, abre o diálogo.
    Paguei(IdOcorrencia, Option<Centavos>),
    Tela(String),
    Acao(String),
    /// Procurar no acervo (a busca que as áreas já têm).
    Documentos(String),
    Coletar,
    Decidir,
    /// Mandar o texto à Rita.
    Rita(String),
}

/// Uma linha da barra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub titulo: String,
    pub detalhe: String,
    pub alvo: Alvo,
}

impl Item {
    fn novo(titulo: impl Into<String>, detalhe: impl Into<String>, alvo: Alvo) -> Self {
        Self {
            titulo: titulo.into(),
            detalhe: detalhe.into(),
            alvo,
        }
    }
}

/// Minúsculas, sem acento, com um espaço só entre as palavras.
pub fn normalizar(texto: &str) -> String {
    texto
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            outro => outro,
        })
        .collect()
}

/// "paguei X", "já paguei a X", "pago X": devolve o X (já normalizado, sem o artigo).
pub fn o_que_paguei(texto: &str) -> Option<String> {
    let s = normalizar(texto);
    let mut palavras = s.split(' ').peekable();
    palavras.next_if_eq(&"ja");
    palavras.next_if(|p| matches!(*p, "paguei" | "pago"))?;
    palavras.next_if(|p| matches!(*p, "o" | "a" | "os" | "as"));
    Some(palavras.collect::<Vec<_>>().join(" "))
}

fn casa(palheiro: &str, termo: &str) -> bool {
    normalizar(palheiro).contains(termo)
}

fn item_do_compromisso(c: &Compromisso) -> Item {
    let quando = if c.provado {
        "provado".to_owned()
    } else {
        ciclo::dia_mes(c.vencimento)
    };
    Item::novo(
        c.nome.clone(),
        format!("{}, {quando}", ciclo::reais(c.a_pagar)),
        Alvo::Compromisso(c.id.clone()),
    )
}

/// Quantos itens a barra mostra de cada tipo.
const COMPROMISSOS: usize = 8;
const TELAS: usize = 6;
const ACOES: usize = 6;

/// Interpreta o texto. O primeiro item é o que o Enter executa.
pub fn itens(texto: &str, indice: &Indice) -> Vec<Item> {
    let termo = normalizar(texto);
    let mut r = Vec::new();
    if let Some(o_que) = o_que_paguei(texto) {
        let mut abertos: Vec<&Compromisso> = indice
            .compromissos
            .iter()
            .filter(|c| c.a_pagar_ainda() && casa(&format!("{} {}", c.nome, c.extra), &o_que))
            .collect();
        abertos.sort_by_key(|c| c.vencimento);
        r.extend(abertos.into_iter().take(COMPROMISSOS).map(|c| {
            let valor = (c.a_pagar != Centavos(0)).then_some(c.a_pagar);
            Item::novo(
                format!("Informar que paguei: {}", c.nome),
                format!(
                    "{}, vence {}",
                    valor.map_or("sem valor".to_owned(), ciclo::reais),
                    ciclo::dia_mes(c.vencimento)
                ),
                Alvo::Paguei(c.id.clone(), valor),
            )
        }));
        if !r.is_empty() {
            return r;
        }
    }
    if termo.is_empty() {
        if indice.perguntas > 0 {
            r.push(Item::novo(
                "Decidir as perguntas",
                format!("{} na fila", indice.perguntas),
                Alvo::Decidir,
            ));
        }
        if indice.pode_coletar {
            r.push(Item::novo("Coletar agora", "fontes", Alvo::Coletar));
        }
        r.extend(
            indice
                .compromissos
                .iter()
                .filter(|c| !c.provado)
                .take(5)
                .map(item_do_compromisso),
        );
        return r;
    }
    for l in Lugar::TODOS {
        if casa(l.rotulo(), &termo) {
            r.push(Item::novo(l.rotulo(), "lugar", Alvo::Lugar(l)));
        }
    }
    if indice.pode_coletar && casa("coletar agora", &termo) {
        r.push(Item::novo("Coletar agora", "fontes", Alvo::Coletar));
    }
    r.extend(
        indice
            .compromissos
            .iter()
            .filter(|c| casa(&format!("{} {}", c.nome, c.extra), &termo))
            .take(COMPROMISSOS)
            .map(item_do_compromisso),
    );
    r.extend(
        indice
            .telas
            .iter()
            .filter(|(_, nome)| casa(nome, &termo))
            .take(TELAS)
            .map(|(rota, nome)| Item::novo(nome.clone(), "tela", Alvo::Tela(rota.clone()))),
    );
    if termo.len() >= 2 {
        r.extend(
            indice
                .acoes
                .iter()
                .filter(|(_, rotulo)| casa(rotulo, &termo))
                .take(ACOES)
                .map(|(id, rotulo)| Item::novo(rotulo.clone(), "ação", Alvo::Acao(id.clone()))),
        );
        let buscado = texto.trim();
        if r.is_empty() && indice.tem_rita {
            r.push(Item::novo(
                format!("Pedir à Rita: {buscado}"),
                "Rita",
                Alvo::Rita(buscado.to_owned()),
            ));
        }
        r.push(Item::novo(
            format!("Procurar \u{201c}{buscado}\u{201d} nos documentos"),
            "acervo",
            Alvo::Documentos(buscado.to_owned()),
        ));
    }
    r
}

/// O estado da barra entre quadros.
#[derive(Debug, Default)]
pub struct BarraUnica {
    aberta: bool,
    pub texto: String,
    pub selecionado: usize,
    /// Pedir o foco do campo no próximo desenho.
    pub(crate) focar: bool,
    /// O Enter que o teclado consumiu antes de a casca desenhar.
    pub(crate) confirmar: bool,
    /// O que ela sabe achar, lido ao abrir.
    pub(crate) indice: Option<Indice>,
    /// A conversa com a Rita: fica entre uma abertura e outra.
    pub rita: crate::rita_barra::Conversa,
}

impl BarraUnica {
    pub fn aberta(&self) -> bool {
        self.aberta
    }

    pub fn abrir(&mut self) {
        *self = Self {
            aberta: true,
            focar: true,
            rita: std::mem::take(&mut self.rita),
            ..Self::default()
        };
    }

    pub fn fechar(&mut self) {
        *self = Self {
            rita: std::mem::take(&mut self.rita),
            ..Self::default()
        };
    }

    /// Ctrl+K abre e fecha; aberta, as setas, o Enter e o Esc são dela. Roda antes de a casca
    /// ler o teclado, e tira do quadro o que consumiu.
    pub fn teclado(&mut self, ctx: &egui::Context) {
        let aberta = self.aberta;
        let (mut atalho, mut delta, mut enter, mut esc) = (false, 0_isize, false, false);
        ctx.input_mut(|i| {
            i.events.retain(|e| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = e
                else {
                    return true;
                };
                match key {
                    egui::Key::K if modifiers.command && !modifiers.alt && !modifiers.shift => {
                        atalho = true;
                    }
                    egui::Key::ArrowDown if aberta => delta += 1,
                    egui::Key::ArrowUp if aberta => delta -= 1,
                    egui::Key::Enter if aberta => enter = true,
                    egui::Key::Escape if aberta => esc = true,
                    _ => return true,
                }
                false
            });
        });
        if atalho {
            if self.aberta {
                self.fechar();
            } else {
                self.abrir();
            }
            return;
        }
        if esc {
            self.fechar();
            return;
        }
        self.selecionado = self.selecionado.saturating_add_signed(delta);
        self.confirmar |= enter;
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use sbf_planejamento::Competencia;

    fn c(nome: &str, dia: u8, valor: i64) -> Compromisso {
        Compromisso {
            id: IdOcorrencia {
                recorrente: nome.to_owned(),
                competencia: Competencia { ano: 2027, mes: 1 },
                parcela: None,
            },
            nome: nome.to_owned(),
            extra: "Casa".to_owned(),
            a_pagar: Centavos(valor),
            vencimento: Data::nova(2027, 1, dia).expect("data"),
            provado: false,
            informado: false,
            saida: true,
        }
    }

    fn indice() -> Indice {
        let mut provada = c("Música", 2, 2190);
        provada.provado = true;
        let mut salario = c("Salário", 15, 500_000);
        salario.saida = false;
        let mut informada = c("Gás", 3, 9000);
        informada.informado = true;
        Indice {
            compromissos: vec![
                c("Água", 5, 9630),
                c("Aluguel", 7, 150_000),
                provada,
                salario,
                informada,
                c("Sem valor", 9, 0),
            ],
            telas: vec![("conexoes".into(), "Conexões".into())],
            acoes: vec![("casca.tela-cheia".into(), "Tela cheia".into())],
            pode_coletar: true,
            tem_rita: true,
            perguntas: 2,
        }
    }

    fn titulos(t: &str) -> Vec<String> {
        itens(t, &indice()).into_iter().map(|i| i.titulo).collect()
    }

    #[test]
    fn paguei_aceita_as_formas_e_so_tira_o_artigo_inteiro() {
        for t in [
            "paguei a água",
            "Já paguei a agua",
            "pago agua",
            "PAGUEI  ÁGUA",
        ] {
            assert_eq!(o_que_paguei(t).as_deref(), Some("agua"), "{t}");
        }
        // "aluguel" começa com "a", que não é o artigo.
        assert_eq!(o_que_paguei("paguei aluguel").as_deref(), Some("aluguel"));
        assert_eq!(o_que_paguei("paguei").as_deref(), Some(""));
        assert_eq!(o_que_paguei("pagamento"), None);
        assert_eq!(o_que_paguei("agua paguei"), None);
    }

    #[test]
    fn paguei_so_oferece_saidas_em_aberto() {
        let r = itens("já paguei a água", &indice());
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].titulo, "Informar que paguei: Água");
        assert!(matches!(r[0].alvo, Alvo::Paguei(_, Some(Centavos(9630)))));
        // Sem o X: todas as abertas, da mais antiga; nem provada, nem informada, nem entrada.
        assert_eq!(
            titulos("paguei"),
            [
                "Informar que paguei: Água",
                "Informar que paguei: Aluguel",
                "Informar que paguei: Sem valor"
            ]
        );
        assert!(matches!(
            itens("paguei sem valor", &indice())[0].alvo,
            Alvo::Paguei(_, None)
        ));
        // Provada não se paga de novo: sobra procurar.
        assert!(!titulos("paguei musica")[0].starts_with("Informar"));
    }

    #[test]
    fn lugar_compromisso_tela_e_acao_vem_pelo_nome() {
        assert_eq!(titulos("ofi")[0], "Oficina");
        assert_eq!(titulos("agua")[0], "Água");
        assert_eq!(titulos("conex")[0], "Conexões");
        assert_eq!(titulos("tela ch")[0], "Tela cheia");
        let r = itens("nota fiscal", &indice());
        assert_eq!(
            r.last().map(|i| i.alvo.clone()),
            Some(Alvo::Documentos("nota fiscal".into()))
        );
    }

    #[test]
    fn so_o_que_nao_casou_vai_a_rita() {
        assert_eq!(
            titulos("pause a assinatura")[0],
            "Pedir à Rita: pause a assinatura"
        );
        assert!(
            !titulos("agua")
                .iter()
                .any(|t| t.starts_with("Pedir à Rita"))
        );
        let sem = Indice::default();
        assert!(matches!(
            itens("qualquer", &sem)[0].alvo,
            Alvo::Documentos(_)
        ));
    }

    #[test]
    fn vazia_mostra_o_que_ha_para_fazer() {
        let t = titulos("");
        assert_eq!(&t[..3], ["Decidir as perguntas", "Coletar agora", "Água"]);
        assert!(itens("", &Indice::default()).is_empty());
    }

    #[test]
    fn a_barra_abre_limpa() {
        let mut b = BarraUnica::default();
        b.abrir();
        b.texto = "x".into();
        b.fechar();
        assert!(!b.aberta() && b.texto.is_empty());
    }
}
