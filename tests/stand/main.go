// Стенд для проверки LastCall без интернета: изображает гостевой вход VK Teams, сервер звонков,
// видеосервер (SFU) и ретранслятор TURN с жёстким ограничением скорости на каждое выделение.
// Реализации TURN и WebRTC здесь независимые (pion), поэтому ошибки формата в ядре видны.
package main

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"flag"
	"fmt"
	"log"
	"net"
	"net/http"
	"os"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/gorilla/websocket"
	"github.com/pion/rtcp"
	"github.com/pion/turn/v4"
	"github.com/pion/webrtc/v4"
)

var (
	ip       = flag.String("ip", "127.0.0.1", "адрес стенда")
	rate     = flag.Float64("mbit", 2, "предел на одно выделение TURN, Мбит/с")
	noRelay  = flag.Bool("no-relay", false, "запретить соединение ретрансляторов между собой")
	perUser  = flag.Int("per-user", 10, "выделений на один доступ")
	sfuMbit  = flag.Float64("sfu-mbit", 20, "предел видеосервера на участника")
	noGuests = flag.Bool("no-guests", false, "VK не пускает гостей: только аккаунты")
	accounts = map[string]bool{}
	mu       sync.Mutex
	rooms    = map[string]*room{}
	nextID   = int64(1000)
	allocs   = map[string]int{}
	sessions = map[string]bool{}
)

type room struct {
	vk       bool
	hash     string
	topology string
	people   map[int64]*person
}
type person struct {
	id   int64
	room *room
	ws   *websocket.Conn
	wmu  sync.Mutex
	pc   *webrtc.PeerConnection
	out  *webrtc.TrackLocalStaticRTP
	want map[int64]bool
	pol  policer
}
type policer struct {
	mu     sync.Mutex
	tokens float64
	last   time.Time
}

// Жёстко, без очереди: лишнее пропадает.
func (p *policer) ok(n int, mbit float64) bool {
	p.mu.Lock()
	defer p.mu.Unlock()
	now := time.Now()
	p.tokens = min(p.tokens+now.Sub(p.last).Seconds()*mbit*1e6/8, mbit*1e6/8*0.04)
	p.last = now
	if p.tokens < float64(n) {
		return false
	}
	p.tokens -= float64(n)
	return true
}

func rnd(n int) string { b := make([]byte, n); rand.Read(b); return hex.EncodeToString(b) }
func reply(w http.ResponseWriter, v any) { json.NewEncoder(w).Encode(v) }

type m = map[string]any

func (p *person) send(v any) {
	p.wmu.Lock()
	defer p.wmu.Unlock()
	if p.ws != nil {
		p.ws.WriteJSON(v)
	}
}
func (r *room) others(p *person) (o []*person) {
	for _, x := range r.people {
		if x != p && x.ws != nil {
			o = append(o, x)
		}
	}
	return
}

func bundle(r *room, link bool) m {
	nextID++
	id := nextID
	r.people[id] = &person{id: id, room: r, want: map[int64]bool{}}
	user := fmt.Sprintf("%d:%d", time.Now().Unix()+28800, id)
	v := m{"id": rnd(16), "token": rnd(8), "client_type": "VK_TEAMS", "device_idx": 0,
		"endpoint":    fmt.Sprintf("ws://%s:8080/ws2?externalUserId=x&token=t&peerId=%d", *ip, id+peerOff),
		"turn_server": m{"urls": []string{fmt.Sprintf("turn:%s:19302", *ip), fmt.Sprintf("turn:%s:19302?transport=tcp", *ip)}, "username": user, "credential": "pw-" + user}}
	if link {
		v["join_link"] = "https://calls.myteam.mail.ru/join/" + r.hash
	}
	return v
}

func fb(w http.ResponseWriter, q *http.Request) {
	q.ParseForm()
	f := q.Form
	mu.Lock()
	defer mu.Unlock()
	acct := f.Get("application_key") == "TESTPUBKEY1"
	if f.Get("application_key") != "CIAPPDKGDIHBABABA" && !acct {
		reply(w, m{"error_code": 100, "error_msg": "key"})
		return
	}
	switch f.Get("method") {
	case "auth.anonymLogin":
		var d struct{ Auth_token string }
		json.Unmarshal([]byte(f.Get("session_data")), &d)
		if acct && !strings.HasPrefix(d.Auth_token, "ct-") {
			reply(w, m{"error_code": 102, "error_msg": "token"})
			return
		}
		s := rnd(8)
		sessions[s] = true
		accounts[s] = acct
		reply(w, m{"session_key": s, "uid": "1"})
		return
	}
	if !sessions[f.Get("session_key")] || (!acct && f.Get("anonymToken") == "") || accounts[f.Get("session_key")] != acct {
		reply(w, m{"error_code": 102, "error_msg": "session"})
		return
	}
	if !acct && *noGuests {
		reply(w, m{"error_code": 960, "error_msg": "guests"})
		return
	}
	switch f.Get("method") {
	case "vchat.startConversation":
		r := &room{vk: acct, hash: "room" + rnd(10), topology: "DIRECT", people: map[int64]*person{}}
		rooms[r.hash] = r
		reply(w, bundle(r, true))
	case "vchat.joinConversationByLink":
		r := rooms[f.Get("joinLink")]
		if r == nil {
			reply(w, m{"error_code": 1114, "error_msg": "link"})
			return
		}
		if r.vk && !acct {
			reply(w, m{"error_code": 960, "error_msg": "guests"})
			return
		}
		reply(w, bundle(r, false))
	}
}

func ws(w http.ResponseWriter, q *http.Request) {
	id, _ := strconv.ParseInt(q.URL.Query().Get("peerId"), 10, 64)
	id -= peerOff
	if ct := q.URL.Query().Get("clientType"); ct != "VK_TEAMS" && ct != "VK" {
		http.Error(w, "clientType", 400)
		return
	}
	c, err := (&websocket.Upgrader{CheckOrigin: func(*http.Request) bool { return true }}).Upgrade(w, q, nil)
	if err != nil {
		return
	}
	mu.Lock()
	var p *person
	for _, r := range rooms {
		if x := r.people[id]; x != nil {
			p = x
		}
	}
	if p == nil {
		mu.Unlock()
		c.Close()
		return
	}
	p.ws = c
	r := p.room
	ps := []m{}
	for _, x := range r.others(p) {
		ps = append(ps, m{"id": x.id, "peerId": m{"id": x.id + peerOff}, "state": "ACCEPTED"})
	}
	ps = append(ps, m{"id": id, "peerId": m{"id": id + peerOff}, "state": "ACCEPTED"})
	flip := len(ps) > 2 && r.topology == "DIRECT"
	top := r.topology
	if flip {
		r.topology = "SERVER"
	}
	oth := r.others(p)
	mu.Unlock()
	p.send(m{"type": "notification", "notification": "connection", "conversation": m{"topology": top, "participants": ps}})
	for _, x := range oth {
		x.send(m{"type": "notification", "notification": "participant-joined", "participantId": id})
	}
	if flip {
		for _, x := range append(oth, p) {
			x.send(m{"type": "notification", "notification": "topology-changed", "topology": "SERVER"})
		}
	}
	stop := make(chan bool)
	go func() {
		for {
			select {
			case <-stop:
				return
			case <-time.After(5 * time.Second):
				p.wmu.Lock()
				c.WriteMessage(1, []byte("ping"))
				p.wmu.Unlock()
			}
		}
	}()
	for {
		_, b, err := c.ReadMessage()
		if err != nil {
			break
		}
		if string(b) == "pong" {
			continue
		}
		if !strings.HasPrefix(string(b), `{"command":`) {
			log.Fatal("порядок полей: ", string(b[:40]))
		}
		var v struct {
			Command       string
			Sequence      int64
			ParticipantId int64
			Data          json.RawMessage
			Description   string
		}
		json.Unmarshal(b, &v)
		ack := m{"type": "response", "response": v.Command, "sequence": v.Sequence}
		switch v.Command {
		case "transmit-data":
			mu.Lock()
			x := r.people[v.ParticipantId]
			mu.Unlock()
			if x != nil {
				x.send(m{"type": "notification", "notification": "transmitted-data", "participantId": id, "peerId": m{"id": id + peerOff}, "data": v.Data})
			}
			p.send(ack)
		case "allocate-consumer":
			p.send(ack)
			if err := p.offer(); err != nil {
				log.Fatal(err)
			}
		case "accept-producer":
			if err := p.pc.SetRemoteDescription(webrtc.SessionDescription{Type: webrtc.SDPTypeAnswer, SDP: v.Description}); err != nil {
				log.Fatal("ответ не принят: ", err, "\n", v.Description)
			}
			p.send(ack)
		case "hangup":
			c.Close()
		default:
			p.send(ack)
		}
	}
	close(stop)
	mu.Lock()
	delete(r.people, id)
	oth = r.others(p)
	mu.Unlock()
	if p.pc != nil {
		p.pc.Close()
	}
	for _, x := range oth {
		x.send(m{"type": "notification", "notification": "hungup", "participantId": id, "reason": "HUNGUP"})
	}
}

// Видеосервер: предлагает раздел приёма (с номером формата 100) и раздел отдачи (с номером 96),
// пересылает дорожку «l» тем, кто подписался командой layout.
func (p *person) offer() error {
	me := &webrtc.MediaEngine{}
	me.RegisterCodec(webrtc.RTPCodecParameters{RTPCodecCapability: webrtc.RTPCodecCapability{MimeType: "video/VP8", ClockRate: 90000}, PayloadType: 100}, webrtc.RTPCodecTypeVideo)
	for _, u := range []string{"urn:ietf:params:rtp-hdrext:sdes:mid", "urn:ietf:params:rtp-hdrext:sdes:rtp-stream-id"} {
		me.RegisterHeaderExtension(webrtc.RTPHeaderExtensionCapability{URI: u}, webrtc.RTPCodecTypeVideo)
	}
	se := webrtc.SettingEngine{}
	se.SetLite(true)
	se.SetNetworkTypes([]webrtc.NetworkType{webrtc.NetworkTypeUDP4})
	se.SetIncludeLoopbackCandidate(true)
	se.SetIPFilter(func(i net.IP) bool { return i.String() == *ip })
	pc, err := webrtc.NewAPI(webrtc.WithMediaEngine(me), webrtc.WithSettingEngine(se)).NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		return err
	}
	p.pc = pc
	pc.AddTransceiverFromKind(webrtc.RTPCodecTypeVideo, webrtc.RTPTransceiverInit{Direction: webrtc.RTPTransceiverDirectionRecvonly})
	p.out, _ = webrtc.NewTrackLocalStaticRTP(webrtc.RTPCodecCapability{MimeType: "video/VP8", ClockRate: 90000}, "v", "s"+strconv.FormatInt(p.id, 10))
	pc.AddTransceiverFromTrack(p.out, webrtc.RTPTransceiverInit{Direction: webrtc.RTPTransceiverDirectionSendonly})
	if _, err = pc.CreateDataChannel("x", nil); err != nil {
		return err
	}
	pc.OnConnectionStateChange(func(s webrtc.PeerConnectionState) { log.Println("видео", p.id, s) })
	var notify *webrtc.DataChannel
	pc.OnDataChannel(func(d *webrtc.DataChannel) {
		if d.Label() == "producerNotification" {
			notify = d
			return
		}
		d.OnMessage(func(x webrtc.DataChannelMessage) {
			if len(x.Data) < 5 || x.Data[0] != 0 {
				return
			}
			mu.Lock()
			defer mu.Unlock()
			for id := range p.room.people {
				key := fmt.Sprintf("u%d:sCAMERA", id)
				if id != p.id && strings.Contains(string(x.Data), key) && !p.want[id] {
					p.want[id] = true
					if notify != nil {
						notify.Send(append(append([]byte{1, 0x81, 0xA0 | byte(len(key))}, key...), byte(id%100)))
					}
				}
			}
		})
	})
	pc.OnTrack(func(t *webrtc.TrackRemote, _ *webrtc.RTPReceiver) {
		log.Println("дорожка от", p.id, "rid", t.RID(), t.Codec().MimeType)
		go func() {
			for range time.Tick(time.Second) {
				if pc.WriteRTCP([]rtcp.Packet{&rtcp.PictureLossIndication{MediaSSRC: uint32(t.SSRC())}}) != nil {
					return
				}
			}
		}()
		for {
			k, _, err := t.ReadRTP()
			if err != nil {
				return
			}
			if !p.pol.ok(len(k.Payload), *sfuMbit) {
				continue
			}
			mu.Lock()
			var to []*person
			for _, x := range p.room.people {
				if x.want[p.id] && x.out != nil {
					to = append(to, x)
				}
			}
			mu.Unlock()
			for _, x := range to {
				c := *k
				c.Extension, c.Extensions = false, nil
				x.out.WriteRTP(&c)
			}
		}
	})
	o, err := pc.CreateOffer(nil)
	if err != nil {
		return err
	}
	done := webrtc.GatheringCompletePromise(pc)
	pc.SetLocalDescription(o)
	<-done
	p.send(m{"type": "notification", "notification": "producer-updated", "description": pc.LocalDescription().SDP, "sessionId": "s1"})
	return nil
}

type limited struct {
	net.PacketConn
	in, out policer
	user    string
}

var passed, cut atomic.Int64

func (l *limited) ReadFrom(b []byte) (int, net.Addr, error) {
	for {
		n, a, err := l.PacketConn.ReadFrom(b)
		if err != nil {
			return n, a, err
		}
		if l.in.ok(n, *rate) {
			passed.Add(1)
			return n, a, nil
		}
		cut.Add(1)
	}
}
func (l *limited) WriteTo(b []byte, a net.Addr) (int, error) {
	if !l.out.ok(len(b), *rate) {
		cut.Add(1)
		return len(b), nil
	}
	return l.PacketConn.WriteTo(b, a)
}

type gen struct{}

func (gen) Validate() error { return nil }
func (gen) AllocatePacketConn(network string, _ int) (net.PacketConn, net.Addr, error) {
	c, err := net.ListenPacket("udp4", *ip+":0")
	if err != nil {
		return nil, nil, err
	}
	c.(*net.UDPConn).SetReadBuffer(1 << 20)
	return &limited{PacketConn: c}, c.LocalAddr(), nil
}
func (gen) AllocateConn(string, int) (net.Conn, net.Addr, error) { return nil, nil, fmt.Errorf("нет") }

// Как в VK: номер соединения в адресе сигналинга не совпадает с номером участника звонка.
const peerOff = 7000000000

func main() {
	flag.Parse()
	u, err := net.ListenPacket("udp4", *ip+":19302")
	if err != nil {
		log.Fatal(err)
	}
	u.(*net.UDPConn).SetReadBuffer(4 << 20)
	_, err = turn.NewServer(turn.ServerConfig{
		Realm: "okcdn.ru",
		AuthHandler: func(user, realm string, _ net.Addr) ([]byte, bool) {
			return turn.GenerateAuthKey(user, realm, "pw-"+user), true
		},
		PacketConnConfigs: []turn.PacketConnConfig{{PacketConn: u, RelayAddressGenerator: gen{}, PermissionHandler: func(_ net.Addr, _ net.IP) bool { return !*noRelay }}},
	})
	if err != nil {
		log.Fatal(err)
	}
	http.HandleFunc("/api/v150/rapi/auth/guest", func(w http.ResponseWriter, q *http.Request) {
		var v struct{ Params struct{ Name string; Scopes []string } }
		json.NewDecoder(q.Body).Decode(&v)
		if v.Params.Name == "" || len(v.Params.Scopes) == 0 {
			reply(w, m{"status": m{"code": 40000}})
			return
		}
		reply(w, m{"status": m{"code": 20000}, "results": m{"sn": rnd(6) + "@guest", "token": "abc+/=" + rnd(8)}})
	})
	http.HandleFunc("/api/v150/wim/aim/startSession", func(w http.ResponseWriter, q *http.Request) {
		q.ParseForm()
		if !strings.HasSuffix(q.Form.Get("userSn"), "@guest") || !strings.HasPrefix(q.Form.Get("a"), "abc+/=") {
			reply(w, m{"response": m{"statusCode": 400}})
			return
		}
		reply(w, m{"response": m{"data": m{"aimsid": "1." + rnd(4)}}})
	})
	http.HandleFunc("/api/v150/rapi/okcalls/getAuthToken", func(w http.ResponseWriter, _ *http.Request) {
		reply(w, m{"status": m{"code": 20000}, "results": m{"token": "$uumk" + rnd(8)}})
	})
	http.HandleFunc("/fb.do", fb)
	// API VK для входа аккаунтом: токен вида vktok-<id>.
	http.HandleFunc("/method/", func(w http.ResponseWriter, q *http.Request) {
		q.ParseForm()
		t := q.Form.Get("access_token")
		if !strings.HasPrefix(t, "vktok-") {
			reply(w, m{"error": m{"error_code": 5, "error_msg": "auth"}})
			return
		}
		uid, _ := strconv.ParseInt(strings.TrimPrefix(t, "vktok-"), 10, 64)
		switch strings.TrimPrefix(q.URL.Path, "/method/") {
		case "users.get":
			reply(w, m{"response": []m{{"id": uid, "first_name": "Иван", "last_name": "Тестов"}}})
		case "calls.getSettings":
			reply(w, m{"response": m{"settings": m{"public_key": "TESTPUBKEY1"}}})
		case "messages.getCallToken":
			reply(w, m{"response": m{"token": "ct-" + rnd(6), "api_base_url": fmt.Sprintf("http://%s:8080/", *ip)}})
		case "calls.start":
			mu.Lock()
			r := &room{vk: true, hash: "vkroom" + rnd(10), topology: "DIRECT", people: map[int64]*person{}}
			rooms[r.hash] = r
			mu.Unlock()
			reply(w, m{"response": m{"call_id": "00000000-0000-0000-0000-" + rnd(6), "join_link": "https://vk.com/call/join/" + r.hash}})
		default:
			reply(w, m{"error": m{"error_code": 3, "error_msg": "method"}})
		}
	})
	http.HandleFunc("/ws2", ws)
	// Управление стендом: забыть звонок.
	http.HandleFunc("/forget", func(w http.ResponseWriter, _ *http.Request) {
		mu.Lock()
		for k, r := range rooms {
			delete(rooms, k)
			for _, p := range r.people {
				if p.ws != nil {
					p.ws.Close()
				}
			}
		}
		mu.Unlock()
	})
	http.HandleFunc("/stat", func(w http.ResponseWriter, _ *http.Request) { fmt.Fprintf(w, "passed %d cut %d\n", passed.Swap(0), cut.Swap(0)) })
	fmt.Fprintln(os.Stderr, "стенд готов")
	log.Fatal(http.ListenAndServe(*ip+":8080", nil))
}
